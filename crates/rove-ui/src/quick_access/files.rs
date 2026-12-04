//! 快速打开的文件候选：工作区文件列表的增量索引，按键间的前缀剪枝，历史文件加权。
//!
//! 排序完全由 `rove-fuzzy`（VS Code `fuzzyScorer`）决定：label = 文件名，description = 相对目录，
//! path = 相对路径（分隔符为 `\`，与 VS Code 在 Windows 上一致）。
//!
//! 性能（大型 Unity 项目约 2.1 万个 `.cs` 文件外加其他文件，每次按键 < 16 ms）：
//! - 纯 ASCII 的路径（绝大多数）放在一整块连续的字节里，字符集合掩码单独放在紧凑的数组里：打分按顺序扫内存，
//!   绝大多数候选在掩码这一步就被否决；非 ASCII 的候选用预先算好 UTF-16 与小写形式的 [`Target`]；
//! - 打分只产生摘要（分数与匹配区间的首尾，不分配）；排名确定后才给前 [`MAX_RESULTS`] 个生成高亮区间；
//! - 查询是上一次查询的延长时，只在上一次的匹配集合里重新打分（前缀剪枝，见 [`Search`]）；
//! - 候选多时在线程池里并行打分：候选切成小块，谁先空下来谁取下一块（见 [`block`]），最后归并各线程的前 N 名
//!   （VS Code 同样最多显示 512 条文件结果）。
use super::Picks;
use crate::{list_widget::quick_input::RowDecor, lists::ItemId, lists::Row};
use rove_base::WorkspacePath;
use rove_fuzzy::{
    ascii_masks, compare_anything, compare_keys, compare_scored, prepare_query,
    score_ascii_summary, score_item, score_target_summary, utf16_to_byte_ranges, CmpKey, CmpTexts,
    ItemScore, PreparedQuery, Scored, Summary, Target, LABEL_SCORE_THRESHOLD, PATH_IDENTITY_SCORE,
    SEP,
};
use rove_workspace::{EntryKind, FileEvent, Workspace};
use std::{
    cmp::Ordering,
    collections::HashMap,
    ops::Range,
    sync::{
        atomic::{AtomicI32, Ordering as AtomicOrdering},
        Arc,
    },
};

/// 文件结果的最大条数（VS Code `AnythingQuickAccessProvider.MAX_RESULTS`）。
pub const MAX_RESULTS: usize = 512;

/// 一个文件候选的冷数据（路径、非 ASCII 候选的预处理文本）；打分用的热数据在 [`FileIndex`] 的紧凑数组里。
#[derive(Debug)]
pub struct FileEntry {
    pub path: WorkspacePath,
    /// 非 ASCII 的候选：预先算好 UTF-16 与小写形式。ASCII 的候选为 `None`。
    wide: Option<Box<Target>>,
}

/// 打分用的热数据，每个候选 32 字节，按顺序存放。
#[derive(Clone, Copy, Debug, Default)]
struct Hot {
    /// ASCII 路径在 `arena` 里的位置与长度（非 ASCII 候选为 0）。
    offset: u32,
    len: u16,
    /// label（文件名）在路径里的起点；没有目录时为 0。
    label_start: u16,
    ascii: bool,
    label_mask: u64,
    combined_mask: u64,
}

/// 一个候选的显示文本。
pub struct FileText<'a> {
    pub label: &'a str,
    /// 相对目录（没有目录时为 `None`）。
    pub description: Option<&'a str>,
    /// 相对路径（分隔符为平台分隔符）。
    pub path: &'a str,
}

/// 工作区文件列表。查找按路径（区分大小写的显示路径）。
#[derive(Default)]
pub struct FileIndex {
    entries: Vec<FileEntry>,
    hot: Vec<Hot>,
    /// 全部 ASCII 路径依次追加（删除只留下空洞，见 `wasted`）。
    arena: Vec<u8>,
    wasted: usize,
    by_path: HashMap<Arc<str>, usize>,
    /// 每次内容变化加一：作废按键间的剪枝缓存。
    generation: u64,
    /// 对应的工作区快照版本：晚于它的文件事件才需要应用。
    pub revision: u64,
    /// 工作区初次扫描是否已完成。
    pub complete: bool,
}

impl FileIndex {
    /// 从工作区读取全部文件（分页）。后台线程调用。
    pub fn from_workspace(workspace: &dyn Workspace) -> Self {
        let revision = workspace.revision().0;
        let mut index = Self::default();
        let mut start = 0;
        const PAGE: usize = 8192;
        while let Ok(page) = workspace.files(start..start + PAGE) {
            let got = page.items.len();
            index.complete = page.complete;
            for entry in page.items.iter() {
                if matches!(entry.kind, EntryKind::File) {
                    index.insert(entry.path.clone());
                }
            }
            if got < PAGE {
                break;
            }
            start += PAGE;
        }
        index.revision = revision;
        index
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, index: u32) -> Option<&FileEntry> {
        self.entries.get(index as usize)
    }

    pub fn find(&self, path: &str) -> Option<u32> {
        self.by_path.get(path).map(|i| *i as u32)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn insert(&mut self, path: WorkspacePath) {
        if self.by_path.contains_key(path.as_str()) {
            return;
        }
        let native = path.as_str().replace('/', &SEP.to_string());
        let label_start = native.rfind(SEP).map_or(0, |i| i + 1);
        let mut hot = Hot {
            label_start: label_start.min(u16::MAX as usize) as u16,
            ..Hot::default()
        };
        let wide = if native.is_ascii() && native.len() < u16::MAX as usize {
            let (label_mask, combined_mask) = ascii_masks(native.as_bytes(), label_start);
            hot = Hot {
                offset: self.arena.len() as u32,
                len: native.len() as u16,
                label_start: label_start as u16,
                ascii: true,
                label_mask,
                combined_mask,
            };
            self.arena.extend_from_slice(native.as_bytes());
            None
        } else {
            let (description, label) = native.split_at(label_start);
            let description = description.strip_suffix(SEP).unwrap_or(description);
            Some(Box::new(Target::new(
                label,
                (!description.is_empty()).then_some(description),
                Some(&native),
            )))
        };
        let key: Arc<str> = path.as_str().into();
        self.by_path.insert(key, self.entries.len());
        self.entries.push(FileEntry { path, wide });
        self.hot.push(hot);
        self.generation += 1;
    }

    fn remove(&mut self, path: &str) {
        let Some(at) = self.by_path.remove(path) else {
            return;
        };
        self.wasted += self.hot[at].len as usize;
        self.entries.swap_remove(at);
        self.hot.swap_remove(at);
        if at < self.entries.len() {
            let moved: Arc<str> = self.entries[at].path.as_str().into();
            self.by_path.insert(moved, at);
        }
        self.generation += 1;
        if self.wasted > 1 << 20 && self.wasted > self.arena.len() / 2 {
            self.compact();
        }
    }

    /// 删除留下的空洞超过一半时重排字节块。
    fn compact(&mut self) {
        let mut arena = Vec::with_capacity(self.arena.len() - self.wasted);
        for hot in &mut self.hot {
            if hot.ascii {
                let from = hot.offset as usize;
                hot.offset = arena.len() as u32;
                arena.extend_from_slice(&self.arena[from..from + hot.len as usize]);
            }
        }
        self.arena = arena;
        self.wasted = 0;
    }

    /// 候选的显示文本。
    pub fn text(&self, index: u32) -> Option<FileText<'_>> {
        let i = index as usize;
        let entry = self.entries.get(i)?;
        if let Some(target) = &entry.wide {
            return Some(FileText {
                label: target.label(),
                description: target.description(),
                path: target.path().unwrap_or(""),
            });
        }
        let hot = &self.hot[i];
        let bytes = &self.arena[hot.offset as usize..hot.offset as usize + hot.len as usize];
        // SAFETY: `arena` 只会追加 `insert` 里检查过的纯 ASCII 字节。
        let path = unsafe { std::str::from_utf8_unchecked(bytes) };
        let start = hot.label_start as usize;
        Some(FileText {
            label: &path[start..],
            description: (start > 0).then(|| &path[..start - 1]),
            path,
        })
    }

    /// 打分（摘要）。`ascii_query` 为真且候选是 ASCII 时走紧凑的字节路径。
    fn summary(
        &self,
        index: u32,
        query: &PreparedQuery,
        ascii_query: bool,
        combined_is_useless: bool,
    ) -> Summary {
        let i = index as usize;
        let hot = &self.hot[i];
        if hot.ascii && ascii_query {
            let bytes = &self.arena[hot.offset as usize..hot.offset as usize + hot.len as usize];
            return score_ascii_summary(
                bytes,
                hot.label_start as usize,
                (hot.label_mask, hot.combined_mask),
                query,
                true,
                combined_is_useless,
            );
        }
        match &self.entries[i].wide {
            Some(target) => score_target_summary(target, query, true),
            None => match self.text(index) {
                Some(t) => {
                    let target = Target::new(t.label, t.description, Some(t.path));
                    score_target_summary(&target, query, true)
                }
                None => Summary::default(),
            },
        }
    }

    /// 完整打分（带匹配区间，用来高亮）。
    pub fn full_score(&self, index: u32, query: &PreparedQuery) -> ItemScore {
        match self.text(index) {
            Some(t) => score_item(t.label, t.description, Some(t.path), query, true),
            None => ItemScore::default(),
        }
    }

    /// 比较器用的长度（UTF-16 码元）：label、description、路径。
    fn cmp_lens(&self, index: u32) -> (u32, u32, u32) {
        let Some(t) = self.text(index) else {
            return (0, 0, 0);
        };
        let ascii = self.hot[index as usize].ascii;
        let units = |s: &str| -> u32 {
            if ascii {
                s.len() as u32
            } else {
                s.chars().map(char::len_utf16).sum::<usize>() as u32
            }
        };
        (
            units(t.label),
            t.description.map_or(0, units),
            units(t.path),
        )
    }

    /// 应用一批文件事件。返回 `true` 表示需要重新读取整个列表（`RescanRequired`）。
    /// 只有目录事件（路径不是文件）或内容变化（`Changed`）不影响候选。
    pub fn apply(&mut self, events: &[FileEvent]) -> bool {
        let mut rescan = false;
        for event in events {
            match event {
                FileEvent::Created(path) => self.insert(path.clone()),
                FileEvent::Removed(path) => {
                    self.remove(path.as_str());
                    // 目录被删除：其下的文件都不再存在
                    let prefix = format!("{}/", path.as_str());
                    let gone: Vec<Arc<str>> = self
                        .by_path
                        .keys()
                        .filter(|k| k.starts_with(&prefix))
                        .cloned()
                        .collect();
                    for k in gone {
                        self.remove(&k);
                    }
                }
                FileEvent::Renamed { from, to } => {
                    let prefix = format!("{}/", from.as_str());
                    let moved: Vec<Arc<str>> = self
                        .by_path
                        .keys()
                        .filter(|k| k.starts_with(&prefix))
                        .cloned()
                        .collect();
                    for k in moved {
                        self.remove(&k);
                        let renamed = format!("{}/{}", to.as_str(), &k[prefix.len()..]);
                        if let Ok(p) = WorkspacePath::new(&renamed) {
                            self.insert(p);
                        }
                    }
                    if self.by_path.contains_key(from.as_str()) {
                        self.remove(from.as_str());
                        self.insert(to.clone());
                    }
                }
                FileEvent::Changed(_) => {}
                FileEvent::RescanRequired => rescan = true,
            }
        }
        rescan
    }
}

/// 打分后的一个候选。
pub struct Hit {
    pub entry: u32,
    pub score: ItemScore,
}

/// `search.quickOpen.history.filterSortOrder`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistorySort {
    /// 按相关度（默认）。
    Default,
    /// 按最近打开。
    Recency,
}

#[derive(Clone, Copy, Debug)]
pub struct SearchOptions {
    pub include_history: bool,
    pub history_sort: HistorySort,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            include_history: true,
            history_sort: HistorySort::Default,
        }
    }
}

#[derive(Default)]
pub struct FileResults {
    /// 最近打开的文件里匹配的（无查询时是全部历史）。
    pub history: Vec<Hit>,
    /// 其余文件的匹配（已按相关度排序，最多 [`MAX_RESULTS`]）。
    pub files: Vec<Hit>,
}

struct Prune {
    original: String,
    generation: u64,
    candidates: Vec<u32>,
}

/// 一次快速打开会话里的搜索状态：记住上一次查询的匹配集合，用于前缀剪枝。
#[derive(Default)]
pub struct Search {
    prune: Option<Prune>,
    /// 打分线程数；`None` 按候选数量与 CPU 核数决定（测试与基准可以固定）。
    threads: Option<usize>,
}

impl Search {
    pub fn reset(&mut self) {
        self.prune = None;
    }

    /// 固定打分线程数（`None` 恢复自动）。
    pub fn set_threads(&mut self, threads: Option<usize>) {
        self.threads = threads;
    }

    /// 对 `query_text` 搜索。`history` 是最近打开的文件（最近的在前）。
    pub fn run(
        &mut self,
        index: &FileIndex,
        query_text: &str,
        history: &[WorkspacePath],
        options: SearchOptions,
    ) -> FileResults {
        let query = prepare_query(query_text);
        let mut results = FileResults::default();
        let history_entries: Vec<u32> = if options.include_history {
            history
                .iter()
                .filter_map(|p| index.find(p.as_str()))
                .collect()
        } else {
            Vec::new()
        };

        if query.normalized.is_empty() {
            // 没有有效查询：只列出历史
            self.prune = None;
            results.history = history_entries
                .into_iter()
                .map(|entry| Hit {
                    entry,
                    score: ItemScore::default(),
                })
                .collect();
            return results;
        }

        // 历史文件：打分；默认按相关度排序，`recency` 保持最近打开的顺序
        let mut in_history = std::collections::HashSet::new();
        for entry in history_entries {
            in_history.insert(entry);
            let score = index.full_score(entry, &query);
            if score.score != 0 {
                results.history.push(Hit { entry, score });
            }
        }
        if options.history_sort == HistorySort::Default {
            insertion_sort(&mut results.history, |a, b| {
                compare_hits(index, a, b, &query)
            });
        }

        // 文件：只在上一次匹配集合里重新打分（查询是上一次的延长时）；候选多时分给几个线程。
        let candidates = self.candidates(index, &query);
        let total = candidates.map_or(index.len(), <[u32]>::len);
        let threads = self.workers_for(total, candidates.is_some(), &query);
        // 各线程共享“第 MAX_RESULTS 名的分数下限”：任何一个线程的前 N 名满了，别处低于它的候选就不用考虑了
        // （否则每个线程都要从头填满自己的前 N 名，插入与比较的总量是单线程的几倍）。
        let floor = AtomicI32::new(0);
        let cursor = Cursor::new(
            total,
            if threads <= 1 {
                total
            } else {
                block(total, threads)
            },
        );
        let work = || score_blocks(&cursor, candidates, index, &query, &in_history, &floor);
        let parts: Vec<Partial> = if threads <= 1 {
            vec![work()]
        } else {
            // 常驻线程池：每次按键新开线程的固定开销（Windows 上以毫秒计）比打分本身还大。
            use rayon::prelude::*;
            (0..threads).into_par_iter().map(|_| work()).collect()
        };
        let matched = join_matched(&parts);
        let tops: Vec<Vec<SummaryHit>> = parts
            .into_iter()
            .map(|p| p.top)
            .filter(|t| !t.is_empty())
            .collect();
        results.files = merge_tops(tops, index, &query)
            .into_iter()
            .map(|hit| Hit {
                entry: hit.entry,
                score: index.full_score(hit.entry, &query),
            })
            .collect();
        self.prune = Some(Prune {
            original: query.original.clone(),
            generation: index.generation(),
            candidates: matched,
        });
        results
    }

    fn workers_for(&self, total: usize, pruned: bool, query: &PreparedQuery) -> usize {
        self.threads
            .unwrap_or_else(|| threads_for(total, pruned, query))
    }

    /// 上一次匹配集合（当且仅当本次查询是上一次的延长，且上一次有有效查询、没有引号）。
    fn candidates<'a>(&'a self, index: &FileIndex, query: &PreparedQuery) -> Option<&'a [u32]> {
        let prune = self.prune.as_ref()?;
        let extends = query.original.starts_with(&prune.original)
            && !prune.original.is_empty()
            && !prune.original.contains('"')
            && prune.generation == index.generation();
        extends.then_some(&prune.candidates[..])
    }
}

fn compare_hits(index: &FileIndex, a: &Hit, b: &Hit, query: &PreparedQuery) -> Ordering {
    let (Some(fa), Some(fb)) = (index.text(a.entry), index.text(b.entry)) else {
        return Ordering::Equal;
    };
    compare_scored(
        &Scored {
            score: &a.score,
            label: fa.label,
            description: fa.description,
            path: Some(fa.path),
        },
        &Scored {
            score: &b.score,
            label: fb.label,
            description: fb.description,
            path: Some(fb.path),
        },
        query,
    )
}

/// 一个线程的结果：它处理过的那些块里匹配到的下标（供下一次按键剪枝）与它见过的最好的 [`MAX_RESULTS`] 个。
#[derive(Default)]
struct Partial {
    /// 按处理顺序追加；`segments` 记下每块占的区间，归并时还原成候选原来的顺序。
    matched: Vec<u32>,
    /// `(块号, matched 里的起点, 终点)`，块号在同一个线程内递增。
    segments: Vec<(u32, u32, u32)>,
    top: Vec<SummaryHit>,
}

/// 搜索过程中的候选：只有分数与匹配区间的首尾（不分配）；排名确定后才为前 N 名生成完整的高亮区间。
struct SummaryHit {
    entry: u32,
    summary: Summary,
    /// 比较器的整数部分：每次比较不再去取候选的字符串。
    label_len: u32,
    description_len: u32,
    path_len: u32,
}

/// 候选少于这个数时不开线程（线程启动的固定开销比打分还大）。
const PARALLEL_THRESHOLD: usize = 12_000;

/// 高匹配密度的多词查询经前缀剪枝后，候选虽变少，剩余打分仍可能很重。
const PRUNED_MULTIWORD_PARALLEL_MIN: usize = 10_000;

fn threads_for(total: usize, pruned: bool, query: &PreparedQuery) -> usize {
    if total < PARALLEL_THRESHOLD {
        if pruned
            && total >= PRUNED_MULTIWORD_PARALLEL_MIN
            && query.values.as_ref().is_some_and(|parts| parts.len() > 1)
        {
            return rayon::current_num_threads().min(2);
        }
        return 1;
    }
    rayon::current_num_threads()
        .clamp(1, 16)
        .min(total / (PARALLEL_THRESHOLD / 2))
        .max(1)
}

/// 动态调度的块大小：每个线程平均拿到十来块。
///
/// 候选是按工作区扫描顺序排列的，同一个目录下的文件挨在一起：像 `Script` 这样的目录名查询，匹配几乎
/// 全挤在少数几段里。按线程数静态等分时，拿到这几段的线程要做掉绝大部分插入与比较，别的线程早早空转——
/// 这就是 8 线程只有约 3 倍加速的主因。改成“先到先取下一块”后，热点段被拆开分给先空下来的线程；
/// 本机还同时开着别的程序，某个线程被操作系统挪走时也不会把一整段拖住。
fn block(total: usize, threads: usize) -> usize {
    (total / (threads * 12)).clamp(512, 4096)
}

/// 分发待打分的块：块号单调递增，谁先空下来谁取下一块。
struct Cursor {
    next: std::sync::atomic::AtomicUsize,
    total: usize,
    block: usize,
}

impl Cursor {
    fn new(total: usize, block: usize) -> Self {
        Self {
            next: std::sync::atomic::AtomicUsize::new(0),
            total,
            block: block.max(1),
        }
    }

    /// 下一块（块号，候选区间）；没有了返回 `None`。
    fn take(&self) -> Option<(u32, Range<usize>)> {
        let n = self.next.fetch_add(1, AtomicOrdering::Relaxed);
        let start = n.checked_mul(self.block)?;
        (start < self.total).then(|| (n as u32, start..(start + self.block).min(self.total)))
    }
}

/// 把各线程的分段按块号还原成候选原来的顺序：剪枝集合与单线程时逐位相同。
fn join_matched(parts: &[Partial]) -> Vec<u32> {
    let mut segments: Vec<(u32, &[u32])> = Vec::new();
    for part in parts {
        for &(block, start, end) in &part.segments {
            segments.push((block, &part.matched[start as usize..end as usize]));
        }
    }
    segments.sort_unstable_by_key(|(block, _)| *block);
    let mut matched = Vec::with_capacity(parts.iter().map(|p| p.matched.len()).sum());
    for (_, segment) in segments {
        matched.extend_from_slice(segment);
    }
    matched
}

/// 一个线程的主循环：不断取下一块打分，直到取完。
fn score_blocks(
    cursor: &Cursor,
    candidates: Option<&[u32]>,
    index: &FileIndex,
    query: &PreparedQuery,
    in_history: &std::collections::HashSet<u32>,
    floor: &AtomicI32,
) -> Partial {
    let mut part = Partial {
        top: Vec::with_capacity(MAX_RESULTS + 1),
        ..Partial::default()
    };
    let mut shared = Floor::new(floor);
    while let Some((id, range)) = cursor.take() {
        let start = part.matched.len() as u32;
        score_block(
            &mut part,
            &mut shared,
            range,
            candidates,
            index,
            query,
            in_history,
        );
        let end = part.matched.len() as u32;
        if end > start {
            part.segments.push((id, start, end));
        }
    }
    part
}

/// “第 [`MAX_RESULTS`] 名的分数下限”的线程本地副本。
///
/// 下限每个候选都要读、每次插入都可能要写。直接读写那个原子变量时，十几个线程会把它所在的缓存行
/// 来回弹，每次读都变成一次缺失——目录名这类“匹配很多”的查询在那里被卡到只有 2 倍加速。
/// 下限只会升高，而且**用一个偏低的值只是多做些无用功、不改变结果**（低于真正下限的候选照样会在
/// 归并时落选），所以读可以隔几百个候选才同步一次，写只在本线程的第 N 名真的变好时才发。
struct Floor<'a> {
    shared: &'a AtomicI32,
    value: i32,
    /// 还能用缓存值多少个候选。
    fresh: u32,
    /// 本线程已经发布过的值。
    published: i32,
}

impl<'a> Floor<'a> {
    /// 隔这么多个候选再去读一次共享下限。
    const REFRESH: u32 = 256;

    fn new(shared: &'a AtomicI32) -> Self {
        Self {
            shared,
            value: shared.load(AtomicOrdering::Relaxed),
            fresh: Self::REFRESH,
            published: 0,
        }
    }

    #[inline]
    fn get(&mut self) -> i32 {
        if self.fresh == 0 {
            self.value = self.value.max(self.shared.load(AtomicOrdering::Relaxed));
            self.fresh = Self::REFRESH;
        }
        self.fresh -= 1;
        self.value
    }

    #[inline]
    fn publish(&mut self, worst: i32) {
        if worst > self.published {
            self.published = worst;
            self.shared.fetch_max(worst, AtomicOrdering::Relaxed);
            self.value = self.value.max(worst);
        }
    }
}

fn score_block(
    part: &mut Partial,
    floor: &mut Floor,
    range: Range<usize>,
    candidates: Option<&[u32]>,
    index: &FileIndex,
    query: &PreparedQuery,
    in_history: &std::collections::HashSet<u32>,
) {
    let Partial { matched, top, .. } = part;
    let ascii_query = query.is_ascii();
    let mut score_one = |entry: u32| {
        let known_floor = floor.get();
        // 前 N 名已经全是 label 级的结果时，只在 description 里匹配的候选排不进去，不必再为它们跑矩阵。
        let useless = known_floor >= LABEL_SCORE_THRESHOLD;
        let summary = index.summary(entry, query, ascii_query, useless);
        if summary.score == 0 {
            return;
        }
        matched.push(entry);
        // 排序的第一关键字就是分数：低于已知的第 MAX_RESULTS 名的直接丢弃。
        // 这一步要排在查历史之前：绝大多数候选都在这里被挡掉，不该为它们做哈希查找。
        // 精确路径始终排第一，多词匹配的分数之和可能超过它的标记值。
        if summary.score != PATH_IDENTITY_SCORE && summary.score < known_floor {
            return;
        }
        if in_history.contains(&entry) {
            return;
        }
        let (label_len, description_len, path_len) = index.cmp_lens(entry);
        let hit = SummaryHit {
            entry,
            summary,
            label_len,
            description_len,
            path_len,
        };
        insert_top(top, hit, index, query);
        if top.len() >= MAX_RESULTS {
            if let Some(worst) = top.last() {
                floor.publish(worst.summary.score);
            }
        }
    };
    match candidates {
        Some(list) => list[range].iter().for_each(|e| score_one(*e)),
        None => (range.start as u32..range.end as u32).for_each(score_one),
    }
}

fn cmp_key(hit: &SummaryHit) -> CmpKey {
    CmpKey {
        score: hit.summary.score,
        label_span: hit.summary.label,
        description_span: hit.summary.description,
        label_len: hit.label_len as usize,
        description_len: hit.description_len as usize,
        path_len: hit.path_len as usize,
        has_path: hit.path_len > 0,
    }
}

fn compare_summary_hits(
    index: &FileIndex,
    a: &SummaryHit,
    b: &SummaryHit,
    query: &PreparedQuery,
) -> Ordering {
    let text = |hit: &SummaryHit| {
        index.text(hit.entry).map_or(
            CmpTexts {
                label: "",
                description: None,
                path: None,
            },
            |t| CmpTexts {
                label: t.label,
                description: t.description,
                path: Some(t.path),
            },
        )
    };
    compare_keys(&cmp_key(a), &cmp_key(b), query, || (text(a), text(b))).then_with(|| {
        // 只按大小写区分的文件名可能被打分比较器判为相等；沿用目录、路径的决胜顺序。
        let (left, right) = (text(a), text(b));
        let compare = |left: Option<&str>, right: Option<&str>| match (left, right) {
            (Some(left), Some(right)) if !left.is_empty() && !right.is_empty() && left != right => {
                compare_anything(left, right, &query.normalized).cmp(&0)
            }
            _ => Ordering::Equal,
        };
        compare(left.description, right.description)
            .then_with(|| compare(left.path, right.path))
            .then_with(|| a.entry.cmp(&b.entry))
    })
}

/// 把各块已排好序的前 N 名归并成全局的前 N 名（逐个取各块队首里最好的）。
fn merge_tops(
    tops: Vec<Vec<SummaryHit>>,
    index: &FileIndex,
    query: &PreparedQuery,
) -> Vec<SummaryHit> {
    if tops.len() == 1 {
        return tops.into_iter().next().unwrap_or_default();
    }
    let mut iters: Vec<std::vec::IntoIter<SummaryHit>> =
        tops.into_iter().map(Vec::into_iter).collect();
    let mut heads: Vec<Option<SummaryHit>> = iters.iter_mut().map(Iterator::next).collect();
    let mut merged = Vec::with_capacity(MAX_RESULTS);
    while merged.len() < MAX_RESULTS {
        let mut best: Option<usize> = None;
        for (i, head) in heads.iter().enumerate() {
            let Some(head) = head else { continue };
            let better = match best.and_then(|b| heads[b].as_ref()) {
                Some(current) => {
                    compare_summary_hits(index, head, current, query) == Ordering::Less
                }
                None => true,
            };
            if better {
                best = Some(i);
            }
        }
        let Some(best) = best else { break };
        merged.extend(heads[best].take());
        heads[best] = iters[best].next();
    }
    merged
}

/// 维护“最好的 `MAX_RESULTS` 个”的有序列表。比较器不保证是严格全序（VS Code 的规则可能不传递），
/// 所以用二分查找插入而不是 `sort`：不会因为不一致的比较器 panic。
fn insert_top(
    top: &mut Vec<SummaryHit>,
    hit: SummaryHit,
    index: &FileIndex,
    query: &PreparedQuery,
) {
    if top.len() >= MAX_RESULTS {
        let worst = top.last().unwrap();
        if compare_summary_hits(index, &hit, worst, query) != Ordering::Less {
            return;
        }
    }
    let at =
        top.partition_point(|x| compare_summary_hits(index, x, &hit, query) != Ordering::Greater);
    top.insert(at, hit);
    top.truncate(MAX_RESULTS);
}

/// 稳定的插入排序：历史条目很少（几十个），且不依赖比较器是严格全序（`sort` 可能因此 panic）。
fn insertion_sort<T>(items: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && cmp(&items[j - 1], &items[j]) == Ordering::Greater {
            items.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// 分组标签。
pub struct FileLabels {
    pub recent: Arc<str>,
    pub files: Arc<str>,
}

impl FileResults {
    pub fn is_empty(&self) -> bool {
        self.history.is_empty() && self.files.is_empty()
    }

    /// 转成列表行：历史在前（“最近打开”），其后是“文件结果”。
    pub fn picks(&self, index: &FileIndex, labels: &FileLabels) -> Picks {
        let mut picks = Picks::default();
        if !self.history.is_empty() {
            picks.separator(labels.recent.clone());
        }
        for hit in &self.history {
            push_hit(&mut picks, index, hit);
        }
        if !self.files.is_empty() {
            picks.separator(labels.files.clone());
        }
        for hit in &self.files {
            push_hit(&mut picks, index, hit);
        }
        picks
    }
}

fn push_hit(picks: &mut Picks, index: &FileIndex, hit: &Hit) {
    let (Some(file), Some(text)) = (index.entry(hit.entry), index.text(hit.entry)) else {
        return;
    };
    let ranges = |matches: &Option<Vec<rove_fuzzy::Match>>, text: &str| -> Vec<Range<usize>> {
        matches
            .as_deref()
            .map(|m| utf16_to_byte_ranges(text, m))
            .unwrap_or_default()
    };
    let label_highlights = ranges(&hit.score.label_match, text.label);
    let detail_highlights = text
        .description
        .map(|d| ranges(&hit.score.description_match, d))
        .unwrap_or_default();
    picks.push(
        Row {
            id: ItemId(file.path.as_str().into()),
            label: text.label.into(),
            detail: text.description.map(Into::into),
            depth: 0,
            expandable: false,
            expanded: false,
            disabled: false,
        },
        RowDecor {
            icon: None,
            file_icon: true,
            label_highlights,
            detail_highlights,
            trailing: None,
        },
    );
}

#[cfg(test)]
mod pruned_multiword_worker_tests {
    use super::*;

    #[test]
    fn pruned_multiword_worker_exception_respects_bounds_query_and_pool() {
        let pool = |workers| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap()
        };
        let mixed = prepare_query("enemy spa");
        let one_piece = prepare_query("enemy");
        let one_piece_with_space = prepare_query("enemy ");
        pool(4).install(|| {
            let search = Search::default();
            assert_eq!(search.workers_for(9_999, true, &mixed), 1);
            assert_eq!(search.workers_for(10_000, true, &mixed), 2);
            assert_eq!(search.workers_for(11_999, true, &mixed), 2);
            assert_eq!(search.workers_for(11_999, false, &mixed), 1);
            assert_eq!(search.workers_for(11_999, true, &one_piece), 1);
            assert_eq!(search.workers_for(11_999, true, &one_piece_with_space), 1);
            assert_eq!(search.workers_for(12_000, true, &mixed), 2);
            assert_eq!(search.workers_for(12_000, false, &mixed), 2);
            assert_eq!(search.workers_for(24_000, true, &mixed), 4);
            assert_eq!(search.workers_for(24_000, false, &one_piece), 4);
        });
        pool(1).install(|| assert_eq!(Search::default().workers_for(11_999, true, &mixed), 1));
    }

    #[test]
    fn pruned_multiword_parallel_search_keeps_order_scores_and_highlights() {
        let mut index = FileIndex::default();
        for i in 0..11_620 {
            let path = format!("Assets/Hot/EnemySpawner{i:05}.cs");
            index.insert(WorkspacePath::new(&path).unwrap());
        }
        for i in 0..2_512 {
            let path = format!("Assets/Cold/Different{i:05}.cs");
            index.insert(WorkspacePath::new(&path).unwrap());
        }
        assert_eq!(index.len(), 14_132);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        pool.install(|| {
            let mut automatic = Search::default();
            let mut one = Search::default();
            one.set_threads(Some(1));
            let options = SearchOptions::default();
            automatic.run(&index, "enemy sp", &[], options);
            one.run(&index, "enemy sp", &[], options);

            let query = prepare_query("enemy spa");
            let candidates = automatic.candidates(&index, &query).unwrap();
            assert_eq!(candidates.len(), 11_620);
            assert_eq!(automatic.workers_for(candidates.len(), true, &query), 2);
            assert_eq!(one.workers_for(candidates.len(), true, &query), 1);
            assert!(automatic
                .candidates(&index, &prepare_query("enemy"))
                .is_none());

            for prefix in ["enemy spa", "enemy spaw"] {
                let got = automatic.run(&index, prefix, &[], options);
                let expected = one.run(&index, prefix, &[], options);
                assert_eq!(got.files.len(), MAX_RESULTS);
                assert_eq!(got.files.len(), expected.files.len());
                for (a, b) in got.files.iter().zip(&expected.files) {
                    assert_eq!(a.entry, b.entry);
                    assert_eq!(a.score, b.score);
                }
                assert_eq!(
                    automatic.prune.as_ref().unwrap().candidates,
                    one.prune.as_ref().unwrap().candidates,
                );
            }
        });
    }
}
