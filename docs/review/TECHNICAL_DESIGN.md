# Rove 分支审查工作台（Review Workbench）技术设计文档

> 分支：`feat/review-workbench` · 版本：v1.0-draft · 日期：2026-12-16
> 依赖基线：[ARCHITECTURE.md](../ARCHITECTURE.md) · [PRD.md](PRD.md) · [PLAN.md](PLAN.md)

---

## 1. 架构总览与 Crate 分层

严格遵守 [AGENTS.md](../../AGENTS.md) §2 的核心层隔离硬约束：**核心分析逻辑全部收拢到新增的无 GPUI 核心 crate `crates/rove-review`**，`rove-ui` 仅承担原生视图绘制、WebView2 视觉舞台承载与窗口宿主装配。

```mermaid
flowchart TD
  app[rove-app] --> ui[rove-ui]
  ui --> review[rove-review]
  ui --> ai[rove-ai]
  ui --> buffer[rove-buffer]
  ui --> syntax[rove-syntax]
  ui --> cs[rove-lang-cs]
  ui --> workspace[rove-workspace]
  ui --> theme[rove-theme]
  ui --> config[rove-config]
  ui --> commands[rove-commands]
  ui --> i18n[rove-i18n]

  review --> base[rove-base]
  review --> buffer
  review --> syntax
  review --> cs
  review --> workspace
  review --> config
  review --> ai
  ai --> base
  ai --> config
```

### 1.1 Crate 归属与隔离规则

| Crate / 模块 | 职责 | 允许 `gpui` | 网络访问 |
|---|---|---|---|
| `crates/rove-review`（新增，登记至 `.github/core-crates.txt`） | Git 只读差异读取、虚拟分层、AST 实体与重构感知 Diff、确定性热力评分、基于 `CsQueries` 的影响半径图谱、运行时序轨迹解析与静态调用差分、审查画布 IR 序列化与 AI 输出确定性校验器 | **禁止** | **禁止**（所有外联委托给 `rove-ai`） |
| `crates/rove-ai`（新增，登记至 `.github/core-crates.txt`） | 本机 AI 接入抽象层：订阅 CLI 适配器（`claude` / `codex` / `agy`）、Direct API 适配器（OpenAI Compatible / Anthropic / Gemini，使用 Windows 原生 WinHTTP）、Windows DPAPI 凭据加密存储、连通性测试探针 | **禁止** | **受控允许**（仅 WinHTTP；需同步修订 `PROJECT_CHARTER` §2.1 与 `xtask/src/deps.rs` 白名单；仅用户显式触发） |
| `crates/rove-ui/src/webview_host/`（由 `markdown/webview.rs` 抽离泛化） | 通用 Windows WebView2 宿主：零外网拦截、GDI 浮层洞裁切（`SetWindowRgn`）、DPI 同步、空闲回收、双向 `postMessage` 通道 | 允许 | 禁止（远程请求 403） |
| `crates/rove-ui/src/review/`（新增） | 审查侧边栏视图（分层 + 文件/符号树）、本机 AI 配置与连通测试面板、审查画布编辑器标签（托管 WebView2 视觉舞台：`Spatial Canvas` / `Blast-Radius` / `Sequence Diff`）、五类登记项（`registry.rs`） | 允许 | 禁止 |
| `crates/rove-ui/src/code_view/`（轻量扩展） | 热力图边栏色带、低饱和度行底色、热力过滤淡化、Minimap 热力刻度（`MarkerKind::ReviewHeatHigh/Mid`）、纯重构单行内联折叠胶囊 | 允许 | 禁止 |
| `crates/rove-ui/src/skeleton/workbench/review_host.rs`（新增） | 窗口级装配：订阅分支变化、调度后台 `ReviewEngine`、联动右侧 `CodeView` 跳转与面包屑返回点 | 允许 | 禁止 |

### 1.2 线程模型与生命周期（对齐 ARCHITECTURE.md §3）
1. **UI 线程零重计算**：所有 `git2` 树遍历、blob 读取、Tree-sitter 解析、`CsQueries` 引用反查、热力与图谱构建一律在后台执行器执行，产出不可变 `Arc<ReviewSnapshot>`。
2. **代次与协作取消**：每次切换基准分支、刷新或切换工作区时递增 `ReviewGeneration(u64)` 并取消旧 `Cancellation` 令牌；后台结果回推 UI 线程前校验代次与工作区身份，过期结果直接丢弃。
3. **惰性启动与按需回收**：
   - 未激活「审查」容器且未开启热力叠加时，`ReviewEngine` 不执行任何分析；
   - `Review Canvas` 的 WebView2 控制器仅在用户首次打开画布标签页时创建，标签页隐藏时 `TrySuspend()`，持续空闲超过配置阈值（复用 Markdown 预览回收策略）自动释放。

---

## 2. 目标 1：旧分支审查功能的安全拆除设计

经代码库静态审计，旧分支审查代码与日常工作区本地修改（`worktree_status.rs`）、编辑器 Git 边栏（`code_view/git_diff.rs`）共用 3 个底层辅助符号：`workspace_repository`、`relative_path`、`Change`。因此拆除必须**先抽离公共读取函数，再删除旧分支 UI 与逻辑**，确保零回归。

### 2.1 精确文件处置清单

| 文件路径 | 动作 | 详细说明 |
|---|---|---|
| `crates/rove-ui/src/explorer/branch_view.rs` | **删除** | 完整删除 522 行旧分支筛选下拉栏、`Picker::{Author, Commit}`、`explorer-branch-*` 控件。 |
| `crates/rove-ui/src/explorer/branch_history.rs` | **拆分后删除** | 将 `workspace_repository`、`relative_path`、`Change` 迁至 `rove-review::git_repo`（或 `explorer/git_repo.rs` 转发）；删除 `Branch`、`Commit`、`Branch::load`、`Branch::changes`。 |
| `crates/rove-ui/src/explorer/branch_tree.rs` | **重命名** | 重命名为 `filtered_tree.rs`，`BranchEntries` 更名为 `FilteredEntries`，仅服务 `worktree_only` 本地改动筛选。 |
| `crates/rove-ui/src/explorer/view.rs` | **清理** | 删除 `showing_branch`、`branch_filter`、`leave_branch_mode`、`branch_summary` 横幅与 `explorer.branch.*` 分支逻辑。 |
| `crates/rove-ui/src/explorer/model.rs` | **清理** | `branch_entries` / `with_branch_entries` 统一更名为 `filtered_entries` / `with_filtered_entries`。 |
| `crates/rove-ui/src/skeleton/workbench.rs` | **清理** | 删除 `explorer.set_branch_root(...)` 与 `sidebar_title_action` 中针对 `EXPLORER` 返回 `branch_toolbar` 的挂载（改为在 `REVIEW` 容器按需挂载新图标工具栏）。 |
| `crates/rove-i18n/src/zh_cn.rs` & `en.json` | **清理** | 删除 `EXPLORER_BRANCH_*`（13 项）与 `explorer.branch.*`（14 项），同步清理 `explorer/registry.rs` 对应登记。 |
| `crates/rove-ui/src/skeleton/workbench/explorer_tests.rs` | **替换** | 删除 `explorer_branch_menu_filters_real_commit_history` 与 `explorer_branch_menu_uses_origin_default_without_main`；保留工作区本地变更与 Git 边栏测试。 |

---

## 3. 核心数据模型（`crates/rove-review`）

### 3.1 比较目标与快照（杜绝历史提交读磁盘 HEAD 错位）
```rust
/// 审查比较区间：支持「基准提交 → 工作区」或「历史合并提交 P1 → P2」
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ReviewRange {
    pub base: GitRev,         // 默认 merge-base(HEAD, main|origin/HEAD)
    pub target: ReviewTarget, // WorkingTree（含未提交改动）或 Commit(Oid)
}

/// 版本化不可变审查快照（全量覆盖守恒）
pub struct ReviewSnapshot {
    pub generation: u64,
    pub range: ReviewRange,
    pub repo_prefix: PathBuf,
    pub files: Arc<[ChangedFile]>,
    pub layers: Arc<[VirtualLayer]>,         // F4：100% 覆盖 files，不重不漏
    pub entity_diffs: Arc<[EntityDiff]>,     // F3：符号级增量 + 重构折叠
    pub heat_index: Arc<HeatIndex>,          // F2：文件级 + 行级 0..100 热度与因子
    pub canvas_graph: Arc<SpatialGraph>,     // F1：初始空间画布节点与边
    pub blast_index: Arc<BlastRadiusIndex>,  // F5：改动符号 → 内/外环波及点
    pub sequence_diff: Arc<SequenceDiff>,    // F6：实跑轨迹或静态推演时序差分
}
```
- **严格排除规则**：所有变更路径必须经过 `Workspace::rules(&workspace_path)` 检查 `rules.excluded`（仅遵循 `files.exclude` / `rove.files.extraExclude`，**绝不读取 `.gitignore`**）。
- **历史提交读取一致性**：当 `target == Commit(oid)` 时，基线与目标源码全部通过 `git2` 读取对应树对象 blob；当 `target == WorkingTree` 时，目标源码优先读取已打开文档快照或磁盘文件，确保行号与 `CodeView` 100% 对齐。

---

## 4. 六大辅助能力核心算法与集成细节

### 4.1 F3 · 实体级 & 重构感知 Diff（`rove-review::entity_diff`）
1. **符号切分**：对支持的语言（C# 优先，复用 `tree-sitter-c-sharp`；JSON/YAML/XML/MD 复用现有 grammar；未知语言退化为纯行 Hunk），对改前/改后文本分别解析 AST，提取顶层与成员实体（`Class` / `Struct` / `Interface` / `Enum` / `Method` / `Property` / `Field`），生成稳定实体签名与行区间。
2. **三类零语义重构判定（保守宁缺毋滥）**：
   - **FormatOnly**：移除空白与注释后的 token 流逐 token 完全一致。
   - **Moved**：同一文件（或跨文件）内存在配对的「删除实体 + 新增实体」，其归一化 AST 哈希完全相等（保留行号映射 `old_range -> new_range`）。
   - **Renamed**：在方法或类型作用域内，两版 AST 结构完全同构且仅存在双射一致的标识符替换映射（`old_ident <-> new_ident`）。
3. **内联折叠协议**：输出 `Vec<RefactorFold>`（行区间、类型 `Moved | Renamed | FormatOnly`、极简摘要如 `BuildTreeNodes() 88→210`、`m_Tree → m_ResearchTree ×12`、详细 Tooltip 校验信息）。
4. **`CodeView` 集成**：复用现有 `VisualMap` 折叠通道，在 `crates/rove-ui/src/code_view/folds.rs` 新增 `FoldKind::ReviewRefactor`，渲染单行紧凑折叠胶囊（点击展开原地查看真实前后行，关闭 `$(fold)` 开关即刻移除该通道折叠）。

### 4.2 F4 · 虚拟剥洋葱分层（`rove-review::layers`）
1. **五层确定性分类流水线（互斥且完备）**：
   - 规则 1（`AssetsAndMeta`）：按扩展名（`.meta`、`.prefab`、`.unity`、`.asset`、`.png`、`.spriteatlas`、`.shader`、`.mat` 等）归入，同时运行轻量确定性资产基线检查（如新增 `.png.meta` 对比同目录兄弟 `.meta` 的平台压缩段一致性）。
   - 规则 2（`Tests`）：路径匹配测试目录/程序集（`Tests/`、`*Tests.cs`、`*_test.rs` 等）。
   - 规则 3（`GeneratedAndRefactor`）：自动生成标记文件（`// <auto-generated>`、`ScriptAuto/`、`*.g.cs`）或经 F3 判定全部改动均为 `Moved | Renamed | FormatOnly` 的文件。
   - 规则 4（`Contracts`）：包含枚举新增/修改、接口定义变更、`public` 类型/方法签名变更的文件。
   - 规则 5（`CoreLogic`）：其余全部实质运行时代码变更；若单个文件同时包含「纯重构 Hunk」与「业务逻辑 Hunk」，归入 `CoreLogic` 并在文件内用 F3 折叠其重构 Hunk（支持按 Hunk 级过滤视图）。
2. **已阅剥离持久化**：写入 `%APPDATA%\Rove\workspaceStorage\<workspace_key>\review-state.json`，按 `(base_oid, target_key)` 存储已剥离层集合与已阅文件列表，重开窗口不丢失进度。

### 4.3 F2 · 代码热力图染色（`rove-review::heatmap`）
1. **默认离线确定性打分（每改动 Hunk / 行 0..100）**：

| 信号因子 | 权重参考 | 判定来源（100% 离线） |
|---|---|---|
| 改动位于公共基类 / 高派生类（`DerivedTypes > 0`） | +30 | `CsQueries::navigate(DerivedTypes)` |
| 新增控制流分叉（`if` / `switch` / `catch` / 早退 `return`） | +25 | Tree-sitter AST 节点增量 |
| 新增枚举值且存在未改动消费方（Ring 2 > 0） | +25 | F5 影响半径反查 |
| 删除或条件包裹原有事件注册/调用语句 | +20 | AST 语句差分 |
| 关联既有测试存在但本分支测试层 0 改动 | +10 | F4 测试层 + 引用反查 |
| 仅导入/字段声明/注释/纯重构（F3 判定） | 封顶 ≤ 15 | F3 实体分类 |

2. **三档视觉映射（注册至 `ColorRegistry`，禁止硬编码）**：
   - `review.heatHighBackground` / `review.heatHighGutter`（热度 ≥ 80，暗色默认 `#f4877124` / `#f48771`）
   - `review.heatMidBackground` / `review.heatMidGutter`（热度 45–79，暗色默认 `#e5ba7d1c` / `#e5ba7d`）
   - 低温（< 45）：无底色，在开启「中/高热」或「仅高热」过滤时行文本降为低对比度淡化。
3. **`CodeView` 渲染零拷贝接入**：
   - 在 `crates/rove-ui/src/code_view/minimap.rs` 的 `MarkerKind` 追加 `ReviewHeatMid` 与 `ReviewHeatHigh`（优先级位于 `GitModified` 之上）；
   - `CodeView` 持有 `Option<Arc<FileHeatMap>>`（按有序行区间二分查找 `O(log k)`，满足每帧 CPU < 1 ms 预算）；
   - 鼠标悬停在热力行边栏（3px gutter）时，按行区间取出结构化 `HeatReason` 生成原生 Tooltip，不在编辑器正文中堆砌长文字。

### 4.4 F5 · 精确影响半径图谱（`rove-review::blast_radius`）
1. **核心查询链路**：
   - 对 F3 提取的高优先变更符号（新增枚举成员、变更的公共方法/虚方法/基类），在后台线程调用 `CsQueries::navigate`：
     - `NavigationKind::References` → 全仓消费点；
     - `NavigationKind::Implementations` / `DerivedTypes` / `Overrides` → 派生与覆写影响；
   - 将命中文件集合与本分支 `changed_files` 做差集：
     - 交集 → **Ring 1（已同步修改）**；
     - 差集 → **Ring 2（未修改波及点）**，并单独标记命中测试目录的节点为「关联既有测试」。
2. **未改动消费点优先级排序**：
   - 对 Ring 2 文件按需抽取命中行周围 15 行片段，用轻量 AST 规则检测 `switch` 枚举未覆盖、前置断言/集合计数硬契约（如 `Count != 1`）、空值早退等特征，置顶呈现。
3. **大图保护与精度透传**：
   - 单符号默认取前 60 个高优先 Ring 2 节点（支持画布上点击 `+N` 分页展开），避免高扇出符号卡顿；
   - 严格透传 `QueryResult::precision`（`Exact` / `Approximate` / `Syntax`），非 `Exact` 时 UI 在图谱角落仅展示 `$(info)` 图标（悬停解释原因）。
4. **非 C# 语言降级**：对非 C# 文件，利用 `rove-search`（ripgrep 引擎）在后台执行精确标识符全词扫描构造近似 Ring 2，并标注 `Precision::Approximate`。

### 4.5 F1 · 无限画布 & 通用 WebView2 视觉舞台（`rove-ui::webview_host` + `rove-ui::review::canvas`）
1. **为什么视觉舞台复用 Rove 既有 WebView2 宿主**：
   - Rove 在 `crates/rove-ui/src/markdown/webview.rs` 已打通高成熟度的 Windows WebView2 嵌入式架构（STA 初始化、强制关停所有 Chromium 后台联网、`WebResourceRequested` 远程请求一律 403、GDI `SetWindowRgn` 精准挖孔避免遮挡 GPUI 下拉菜单与浮层、DPI 缩放同步与空闲回收）。
   - 将 `markdown/webview.rs` 中与业务无关的宿主壳层抽离为 `crates/rove-ui/src/webview_host/`，Markdown 预览与 Review Canvas 共用同一底座，不引入任何新第三方二进制依赖，体积可控。
2. **双向通信协议（`postMessage` JSON）**：
   - **Host → Canvas**：
     - `setTheme`：下发当前 Rove 主题色板令牌（与 `2026 Dark` / 浅色 / 高对比实时同步，不重建 WebView2）；
     - `setMode`：切换 `canvas`（F1） / `blast`（F5） / `sequence`（F6）；
     - `setSnapshot`：下发精简裁剪后的图谱与代码卡片切片（含语法高亮 token 或由前端本地轻量高亮，所有静态资产编译期打包进二进制，零外链）；
     - `syncFocus`：当用户在右侧 `CodeView` 切换文件/行号时，同步高亮画布中对应节点。
   - **Canvas → Host**：
     - `openCode { path, line, col, pushDetour }`：在右侧原生 `CodeView` 打开并定位（记录审查返回点）；
     - `expandCard { cardId, direction, lines }`：按需拉取更多上下文行；
     - `pullDetourCard { symbolRef }`：调用后台 `CsQueries` 拉取目标定义/未改消费方源码，动态在画布上生成一张相连的支线卡片；
     - `peelLayer { layerId, peeled }`：与左侧审查侧边栏分层状态双向同步。
3. **防“意大利面条”布局策略**：
   - 默认加载「当前未剥离核心层中热度 Top 12 实体」作为初始卡片，按层次有向无环图（Layered DAG）自动排布；
   - 提供 `$(target)` 聚焦开关（仅保留当前选中卡片的 1–2 跳上下游，其余收拢为折叠胶囊），确保大分支下画布始终清爽克制。

### 4.6 F6 · 运行时序 / 行为 Diff（`rove-review::sequence`）
采用**双通道统一中间表示（`SequenceDiff`）**：

```rust
pub enum SequenceSource {
    RecordedTrace { before_path: PathBuf, after_path: PathBuf },
    StaticInferred { precision: Precision },
}

pub struct SequenceEdge {
    pub seq: u32,
    pub from: ActorId,
    pub to: ActorId,
    pub label: Arc<str>,
    pub kind: SequenceDelta, // Unchanged | Added | RemovedOrShortCircuited
    pub location: Option<SourceAnchor>,
    pub detail_tooltip: Arc<str>,
}
```
1. **通道 A · 实跑录制轨迹（`.rove-trace.json`）**：
   - 定义公开极简 JSON Schema（`actors[]`, `calls[{ ts, caller, callee, method, file, line, argsSummary }]`），便于 Unity EditMode 测试、C# 诊断探针或外部脚本输出改前/改后两份轨迹。
   - 使用基于 LCS（最长公共子序列）的调用流差分算法，精确标出新增调用（绿 `+`）与消失/被短路调用（红虚删除线 `-`）。
2. **通道 B · 静态语义推演（开箱默认）**：
   - 无轨迹文件时，选取本分支高热入口方法，对比改前/改后两版 AST 方法体内的有序调用表达式列表（结合 `CsQueries` 解析被调用类型作为泳道参与者），用同一 LCS 算法生成调用序列差分；
   - 在界面角落用 `$(symbol-event)` 图标 + Tooltip 显式标明为「静态推演」，绝不与 `$(beaker)` 实跑录制混淆。

### 4.7 本机 AI 引擎层与连通性测试架构（`crates/rove-ai`）

#### 4.7.1 统一 Provider 抽象与严格结构化输出契约
```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiProviderKind {
    ClaudeCodeCli,      // 本机订阅 claude
    CodexCli,           // 本机订阅 codex
    AgyCli,             // 本机订阅 agy (Antigravity CLI)
    OpenAiCompatibleApi,// OpenAI / DeepSeek / OpenRouter / Ollama 等
    AnthropicApi,       // Anthropic Messages API
    GeminiApi,          // Google Gemini API
}

pub struct ProbeReport {
    pub ok: bool,
    pub latency_ms: u64,
    pub resolved_path_or_url: String,
    pub detected_model: Option<String>,
    pub auth_summary: String,
    pub diagnostic: Option<String>, // 失败时的可执行排障提示
}

pub trait AiProvider: Send + Sync {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport>;
    fn complete_json(&self, req: &StructuredRequest, cancel: &Cancellation) -> Result<serde_json::Value>;
}
```
- **结构化增压边界（防长文、防幻觉）**：
  - `rove-review` 仅向 `rove-ai` 发起受严格 JSON Schema 约束的短请求，产出四类轻量结构化增压信号：
    1. `heat_adjustments[]`：针对具体 `(path, line_range)` 的语义风险调权与 ≤15 字悬停路标（F2）；
    2. `canvas_selection`：推荐展开的 Top-K 架构主干实体 ID 与聚簇组名（F1）；
    3. `core_sublayers[]`：核心业务层 >10 文件时的业务子分组（F4）；
    4. `blast_priority[]`：未改 Ring 2 节点的风险排序与短因（F5）。
  - **100% 本地校验守门**：所有返回的 `path`、`symbol_id`、`line_range` 必须在当前 `ReviewSnapshot` 中存在，未通过校验的条目静默丢弃；请求失败/超时自动无缝回退确定性基线。

#### 4.7.2 四类接入源的精确执行与探测协议

| 接入源 | 自动发现路径（Windows） | 结构化推理调用方式 | `probe()` 连通测试流程 |
|---|---|---|---|
| **Claude Code (`claude`)** | `PATH` → `%USERPROFILE%\.local\bin\claude.exe` | `claude -p --permission-mode plan --tools "" --output-format json --no-session-persistence`（**禁 `--restricted`** 避免破坏 OAuth 刷新；**禁原生 `Glob`** 避免扫描 Unity `Library/` 卡顿） | ① 校验二进制存在 + `claude auth status` 检查 OAuth/登录态；② 发送最小 JSON Echo 探测（超时 10s），返回耗时与模型名 |
| **Codex CLI (`codex`)** | `PATH` → `%APPDATA%\npm\codex.cmd` / `codex.exe` | `codex exec --ignore-user-config --json`（使用临时文件重定向 stdin 传 prompt 规避 Windows 管道死锁；ChatGPT 订阅态不硬传不受支持的 `-m`） | ① 校验二进制与 `--version`；② 最小 `codex exec` JSON 探测（超时 10s），捕获登录态失效或配额错误 |
| **Antigravity CLI (`agy`)** | `PATH` → 用户自定义覆盖路径 | `agy -p "<prompt>" --output-format json`（官方 Headless Print 模式，`stdout` 仅收纯 JSON、`stderr` 收诊断，复用 `~/.gemini/antigravity-cli` 本机登录缓存） | ① 校验二进制与 `agy --version`；② 最小 `agy -p ... --output-format json` 探测（无终端登录态时官方 CLI 直接报错退出，绝不挂起） |
| **Direct API（3 种协议）** | 用户配置 `Base URL` + `Model` + `Key` | **Windows 原生 WinHTTP**（`windows` crate `Win32_Networking_WinHttp`），零 `reqwest`/`hyper`/`rustls`/`tokio` 依赖，自动复用系统代理与 TLS 证书 | 发送极小 `max_tokens=8` 握手请求（或 `/models` + 最小 completion 校验），返回 HTTP 状态码、延迟 ms 与精确排障提示（401/403/404/TLS/超时） |

#### 4.7.3 凭据安全存储与网络合规边界
1. **API Key 加密隔离**：
   - 共用 `settings.json` 中**绝不存放明文 API Key**，仅存储档案 ID、协议、Base URL、模型名与 `keySource`（`"dpapi"` 或 `"env:VAR_NAME"`）。
   - 用户输入的 API Key 使用 Windows **DPAPI**（`CryptProtectData` / `CRYPTPROTECT_UI_FORBIDDEN`，绑定当前 Windows 用户）加密后存入 `%APPDATA%\Rove\ai-secrets.bin`；日志、诊断导出与错误提示一律脱敏。
2. **`xtask/src/deps.rs` 与宪章修订**：
   - 保持 `DENIED` 黑名单不动（仍禁止引入 `reqwest`/`hyper`/`rustls`/`tokio` 等重型 HTTP/TLS 栈，守护发布包 30 MB 预算）；
   - 将 `xtask/src/deps.rs` 的单网络出口常量 `NETWORK_CRATE` 显式升级为双白名单 `NETWORK_CRATES = ["rove-update", "rove-ai"]`，并同步在 `docs/PROJECT_CHARTER.md` 追加修订记录：明确 `rove-ai` 仅在用户主动测试连通或开启 AI 增强审查时发起连接，日常代码阅读与启动零网络请求。

---

## 5. 五类登记清单（严格遵守 AGENTS.md §5.2）

### 5.1 命令（`rove-commands`）
| 命令 ID | 说明（用于命令面板与 Tooltip） | 默认键位 |
|---|---|---|
| `rove.review.open` | 打开审查工作台 | `Ctrl+Shift+G` |
| `rove.review.refresh` | 刷新分支审查快照 | — |
| `rove.review.selectBase` | 切换比较基准分支 / 提交范围 | — |
| `rove.review.openCanvas` | 打开审查画布（空间画布） | — |
| `rove.review.openBlastRadius` | 打开影响半径图谱 | — |
| `rove.review.openSequenceDiff` | 打开运行时序 Diff | — |
| `rove.review.cycleHeatFilter` | 切换代码热力过滤档位 | `Alt+H` |
| `rove.review.toggleRefactorFold` | 切换折叠纯搬移与改名 | `Alt+R` |
| `rove.review.importTrace` | 导入改前/改后运行轨迹文件 | — |
| `rove.review.openAiConfig` | 打开本机 AI 引擎配置与连通测试面板 | — |
| `rove.review.testAiConnection` | 测试当前激活 AI 引擎连通性 | — |
| `rove.review.returnToAnchor` | 从支线返回原审查位置 | —（并兼容 `Alt+←`） |

### 5.2 设置项（`rove-config`，均放在 `rove.review.*` 与 `rove.ai.*`）
- `rove.review.defaultBase` (`string`, 默认 `"auto"`：`main` / `origin/HEAD`)
- `rove.review.heatmap.enabled` (`bool`, 默认 `true`)
- `rove.review.refactorFold.enabled` (`bool`, 默认 `true`)
- `rove.review.canvas.maxExpandedCards` (`number`, 默认 `12`)
- `rove.review.blastRadius.maxOuterNodes` (`number`, 默认 `60`)
- `rove.ai.enabled` (`bool`, 默认 `false`，显式开启才调用本机 AI 增压)
- `rove.ai.activeProfile` (`string`, 当前激活的档案 ID，如 `"claude-cli"` / `"codex-cli"` / `"agy-cli"` / `"api-default"`)
- `rove.ai.profiles` (`array`, 非敏感元数据：档案 ID、类型、CLI 路径覆写、协议、Base URL、模型名、Key 来源；**严禁含明文 Key**)
- `rove.ai.reviewFeatures` (`object`, `{ canvasSelection, semanticHeat, coreSublayers, blastRanking }` 4 项细粒度开关)

### 5.3 颜色键（`rove-theme`，适配深色/浅色/高对比）
- `review.heatHighBackground` / `review.heatHighGutter`
- `review.heatMidBackground` / `review.heatMidGutter`
- `review.refactorFoldBackground` / `review.refactorFoldForeground`
- `review.blastInnerNode` / `review.blastOuterNode`
- `review.sequenceAdded` / `review.sequenceRemoved`

### 5.4 视图与状态栏贡献（`ContributionRegistry`）
- ActivityBar：`rove.view.review`（`order: 20`，图标 `git-compare`）
- SideBar（归属 `rove.view.review`）：`rove.review.layersView`（虚拟分层与文件树）
- EditorTitle（按需显示）：热力过滤图标 `$(flame)`、重构折叠图标 `$(fold)`、实体排序图标 `$(symbol-structure)`、审查画布三模式图标组（`$(layout)` / `$(radio-tower)` / `$(pulse)`）
- StatusLeft：`rove.status.review`（仅在审查模式活跃时显示紧凑基准分支图标与剩余待审数，悬停显示完整范围摘要）

---

## 6. 性能预算、降级与验证边界

| 指标 | 目标预算 | 保障与降级措施 |
|---|---|---|
| 空窗口冷启动 & 内存 | **零回归**（与 v1.1.0 预算一致） | `rove-review` 惰性初始化；WebView2 仅打开审查画布时创建并支持空闲回收 |
| 60 文件混合分支离线快照生成 | ≤ 2.5 s（后台线程，不卡 UI） | 并行 AST 解析（`rayon`）、复用 `rove-buffer::diff`、`Workspace::rules` 早剪枝 |
| `CodeView` 叠加渲染开销 | 每帧增加 < 0.3 ms | 有序行区间二分查找，无每帧堆分配 |
| 超大分支（> 300 改动文件）降级 | 不崩溃、UI 保持 120fps | 仅对前 80 个核心代码文件执行细粒度 AST 重构识别，其余文件按路径归层、打开文件时懒计算热力与折叠 |
| CI 守护检查 | 100% 绿 | `check-core-crates.ps1`、`cargo xtask check-deps`、`cargo xtask check-size`、`cargo xtask licenses --check` |
