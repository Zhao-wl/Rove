# Rove 分支审查工作台（Review Workbench）研发实施计划

> 分支：`feat/review-workbench` · 版本：v1.0-draft · 日期：2026-12-16
> 对应文档：[需求规格说明书](PRD.md) · [技术设计文档](TECHNICAL_DESIGN.md)

---

## 1. 总体策略与分期原则

本分支遵循**「先拆旧立新、先确定性后画布、每阶段可独立验收」**的渐进式交付节奏，共分 6 个阶段（Phase 0–5）：

```mermaid
flowchart LR
  P0["Phase 0\n拆除旧分支审查\n+ rove-review / rove-ai 骨架"] --> P1["Phase 1\nF3 实体/重构 Diff\n+ F4 虚拟剥洋葱分层"]
  P1 --> P2["Phase 2\n本机 AI 配置与连通测试\n+ F2 代码热力图染色"]
  P2 --> P3["Phase 3\n通用 WebViewHost\n+ F5 影响半径图谱"]
  P3 --> P4["Phase 4\nF1 无限画布\nSpatial Canvas"]
  P4 --> P5["Phase 5\nF6 运行时序 Diff\n+ AI 增压联调与整体验收"]
```

每完成一个 Phase 必须满足：
1. `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿；
2. `.github/scripts/check-core-crates.ps1`、`cargo xtask check-deps`、`.github/scripts/check-eol.ps1` 全绿；
3. 为当前 Phase 的新入口补齐单元与端到端集成测试。

---

## 2. 分阶段任务拆解

### Phase 0 · 拆除旧分支审查 & 建立 `rove-review` 骨架
**目标**：彻底清空旧资源管理器分支筛选功能，建立符合分层隔离的 `crates/rove-review` 与活动栏 `$(git-compare)` 入口。

- **核心任务**：
  1. 从 `crates/rove-ui/src/explorer/branch_history.rs` 抽离公共只读 Git 辅助（`workspace_repository`、`relative_path`、`Change`）至独立模块，保障 `worktree_status.rs` 与 `code_view/git_diff.rs` 零回归。
  2. 删除 `branch_view.rs`、旧 `Branch`/`Commit` 逻辑、`explorer/view.rs` 与 `workbench.rs` 中的旧分支筛选钩子、`zh_cn.rs`/`en.json` 中 `explorer.branch.*` 文案，以及旧分支筛选测试；将 `branch_tree.rs` 重命名为 `filtered_tree.rs`。
  3. 新建核心层 crate `crates/rove-review`（无 `gpui` 依赖），在根 `Cargo.toml` 与 `.github/core-crates.txt` 登记；实现 `ReviewRange` 解析与只读 `git2` 树/工作区变更枚举（严格经 `Workspace::rules` 过滤，不读 `.gitignore`）。
  4. 在 `crates/rove-ui/src/review/registry.rs` 通过五类登记机制注册活动栏视图 `rove.view.review`（图标 `git-compare`）、命令、设置、颜色键与极简中英文文案 + Tooltip；在 `workbench/review_host.rs` 完成空壳装配。
- **验收标准**：
  - 资源管理器标题栏不再出现旧分支筛选按钮；工作区本地改动标记、Git 边栏、双文件对比测试全部通过；
  - 活动栏显示 `$(git-compare)`，悬停显示 Tooltip，点击可打开新审查侧边栏并列出当前分支变更文件；
  - `check-core-crates.ps1` 验证 `rove-review` 零 `gpui` 依赖。

---

### Phase 1 · F3 实体级/重构感知 Diff + F4 虚拟剥洋葱分层
**目标**：先落地确定性最高、降噪收益最直接的两项核心能力，使 60+ 文件大分支在原生侧边栏与编辑器里立刻「可瘦身、可聚焦」。

- **核心任务**：
  1. 在 `rove-review::entity_diff` 实现基于 Tree-sitter（C# 优先 + JSON/YAML/XML/MD）的实体提取与 `FormatOnly` / `Moved` / `Renamed` 保守判定算法，输出 `EntityDiff` 与 `RefactorFold`。
  2. 在 `rove-review::layers` 实现 5 层互斥完备虚拟分层（资产/Meta、自动生成与纯重构、契约/枚举、核心业务、测试）及 `.meta` 同目录基线一致性检查，附加 100% 覆盖守恒单元测试。
  3. 在 `rove-ui::review::sidebar` 实现图标优先的分层列表视图：每层支持复选框一键剥离、单文件已阅标记、本地状态持久化（`review-state.json`）与活动栏待审计数联动。
  4. 在 `rove-ui::code_view` 接入 `FoldKind::ReviewRefactor` 单行折叠胶囊与编辑器标题栏 `$(fold)` / `$(symbol-structure)` 图标按钮（悬停出完整 Tooltip）。
- **验收标准**：
  - 构造包含整方法搬移 + 字段重命名 + 1 处真实逻辑变更的 C# 测试用例，开启 `$(fold)` 后准确折叠重构部分、点击可无损展开；
  - 剥离资产层与重构层后，侧边栏与角标实时收敛，刷新/重启后剥离状态保留。

---

### Phase 2 · 本机 AI 配置与连通测试（`crates/rove-ai`）+ F2 代码热力图染色
**目标**：建立统一的本机 AI 引擎配置层（支持订阅 `claude`、`codex`、`agy` 与自定义 API + 连通性测试按钮），同时在原生 `CodeView` 落地「确定性基线 + AI 语义调权」的热力图聚光灯。

- **核心任务**：
  1. 新建核心层 crate `crates/rove-ai`（登记至 `.github/core-crates.txt`，无 `gpui` 依赖；同步修订 `docs/PROJECT_CHARTER.md` §2.1 与 `xtask/src/deps.rs` 仅允许 `rove-update` 与 `rove-ai` 使用原生 WinHTTP）：
     - 实现 `ClaudeCodeCli`、`CodexCli`、`AgyCli` 自动探测与只读结构化调用适配器；
     - 实现基于 Windows 原生 WinHTTP 的 Direct API 适配器（OpenAI Compatible / Anthropic / Gemini）；
     - 实现 Windows DPAPI（`CryptProtectData`）API Key 加密存储（`ai-secrets.bin`）及环境变量引用；
     - 实现统一的异步可取消 `probe()` 连通测试探针（返回延迟 ms、版本/模型、鉴权状态与排障建议）。
  2. 在 `rove-ui::review` 实现克制的本机 AI 配置浮层与审查侧边栏 `$(sparkle)` 状态微点入口：4 源切换（Claude Code / Codex / AGY / API）、每个源独立 `$(plug)` 连通测试按钮、4 项 AI 增压细粒度开关。
  3. 在 `rove-review::heatmap` 实现 0–100 确定性热力评分引擎 + 可选 `rove-ai` 语义风险调权（含 100% 路径/行号校验与失败自动降级），产出 `FileHeatMap` 与 ≤15 字结构化悬停因子。
  4. 扩展 `rove-ui::code_view::minimap::MarkerKind` 增加 `ReviewHeatMid` / `ReviewHeatHigh`，并在 `CodeView` 绘制 3px 热力边栏、低饱和度行底色、悬停 Tooltip 与编辑器标题栏 `$(flame)` 三档过滤控件（`Alt+H`）；侧边栏文件行渲染 3px 迷你热力色条。
- **验收标准**：
  - `claude`、`codex`、`agy` 与自定义 API 均可配置并点击连通测试按钮，实时展示状态图标、延迟 ms 与精准错误提示；API Key 在磁盘与日志中无明文泄露；
  - 未启用 AI 或断网时热力图完整按确定性引擎运行，零报错；
  - 附基准数据（`cargo xtask bench`）：开启热力图后滚动每帧附加开销 < 0.3 ms；`cargo xtask check-deps` 通过。

---

### Phase 3 · 通用 WebView2 视觉舞台 + F5 精确影响半径图谱
**目标**：抽离复用 Rove 既有的安全 WebView2 宿主，率先落地依托 Roslyn 索引的「未改波及面」高价值图谱，并与右侧原生 `CodeView` 跑通双向联动和支线返回栈。

- **核心任务**：
  1. 将 `crates/rove-ui/src/markdown/webview.rs` 的通用宿主能力抽离至 `crates/rove-ui/src/webview_host/`（保留零外网 403 拦截、GDI 浮层挖孔、DPI 同步与空闲回收），回归验证 Markdown 预览与 `markdown_probe`。
  2. 在 `rove-review::blast_radius` 实现基于 `CsQueries`（`References` / `Implementations` / `DerivedTypes` / `Overrides`）的 Ring 0 / Ring 1 / Ring 2 计算、未改动消费点风险排序、分页截断与非 C# `rove-search` 近似回退。
  3. 构建 `Review Canvas` 嵌入式静态前端包（编译期打包进二进制、严禁外链，遵循 `2026 Dark` 与浅色主题令牌同步；同步登记至 `packaging/package-contents.toml`），实现 `$(radio-tower)` 影响半径同心环交互视图。
  4. 打通 `Canvas ↔ CodeView` 双向联动与编辑器面包屑 `$(arrow-left)` 审查返回点图标。
- **验收标准**：
  - 在包含枚举修改的测试仓库上，外环准确列出所有未改动消费文件；点击外环节点右侧原生 `CodeView` 立即定位到精确行号，点击 `$(arrow-left)` 或 `Alt+←` 秒回原审查位置；
  - `netstat` / `WebResourceRequested` 验证 WebView2 零外部网络连接。

---

### Phase 4 · F1 无限画布（Spatial Canvas）
**目标**：在已打通的 `Review Canvas` 视觉舞台上落地「节点即真实代码卡片」的 2D 空间审查体验。

- **核心任务**：
  1. 在 `rove-review::canvas` 实现初始 Top-K 高热卡片选取、Layered DAG 自动排布、模块自动聚簇与 1–2 跳聚焦切片算法。
  2. 在 `Review Canvas` 前端实现 `$(layout)` 空间画布模式：平滑缩放/平移、精简真实代码/Diff 卡片、继承/调用/引用三类有向连线（悬停显关系提示）、卡片顶部纯图标操作（`$(fold-down)` 展开、`$(references)` 拉出支线卡片、`$(go-to-file)` 右侧编辑、`$(close)` 收起）。
  3. 打通 `pullDetourCard` 后台按需加载协议：点击卡片内符号即可通过 `CsQueries` 在画布上即时拖出未改动源码卡片并连线；画布焦点与右侧 `CodeView` 实时同步。
- **验收标准**：
  - 60+ 文件分支下初始画布自动限制在 ≤ 12 张核心卡片且布局清晰无重叠；
  - 可在画布上顺藤拉出 3 层支线源码卡片并自由收起，缩放与拖拽保持 60fps。

---

### Phase 5 · F6 运行时序 Diff、AI 全链路增压联调与整体验收
**目标**：补齐行为时序视角，打通 `rove-ai` 对 F1（画布选卡）、F4（核心子层）、F5（未改影响排序）、F6（静态链补全）的全链路可选增压与校验，完成全量性能、体积、许可与真实大型 Unity 项目验收。

- **核心任务**：
  1. 在 `rove-review::sequence` 实现 `.rove-trace.json` 解析 + LCS 前后调用序列差分（绿 `+` 新增、红虚删除线 `-` 短路/消失），以及无轨迹时的静态 AST+Roslyn 调用序列推演降级。
  2. 在 `Review Canvas` 实现 `$(pulse)` 时序图模式、双通道来源图标标识（`$(beaker)` 实跑录制 vs `$(symbol-event)` 静态推演）、点击箭头直达源码与 `$(folder-opened)` 轨迹导入入口。
  3. 联调 `rove-ai` 对 F1 / F4 / F5 / F6 的结构化增压与确定性校验守门，验证断网/超时/未登录/非法输出时的无感回退。
  4. 补充全量端到端验收测试、性能基准（`cargo xtask bench`）、体积守护（`cargo xtask check-size`）、依赖许可（`cargo xtask licenses --check`），并更新 [docs/ARCHITECTURE.md](../ARCHITECTURE.md) 登记表与 `AGENTS.md` 验证用法。
- **验收标准**：
  - 导入改前/改后 `.rove-trace.json` 正确展示新增与短路调用并可点击跳转；无轨迹时自动展示静态推演并清晰标注来源；
  - 在 `ROVE_TEST_UNITY_MEDIUM` 与 `ROVE_TEST_UNITY_LARGE` 本地真实大分支上完成 6 项功能全链路实测（CI 自动跳过并记录原因）；
  - 全量 CI 检查（fmt / clippy / test / core-crates / check-deps / check-eol / check-size / licenses / dotnet build）全部通过。

---

## 3. 风险矩阵与应对措施

| 风险项 | 影响 | 概率 | 缓解与兜底方案 |
|---|---|---|---|
| **WebView2 浮层遮挡 GPUI 菜单/Tooltip** | 高 | 中 | 完整复用 `markdown/webview.rs` 已验证的 `PreviewWindow` + GDI `SetWindowRgn` 洞裁切机制，补充浮层重叠端到端测试。 |
| **大分支画布节点过多变成“意大利面条”** | 高 | 高 | 严格强制默认上限（≤ 12 展开卡片）+ 自动模块聚簇 + 一键 `$(target)` 聚焦 1–2 跳邻居；超 300 文件分支触发懒分析降级。 |
| **C# Roslyn 索引未就绪或非 C# 项目** | 中 | 中 | `BlastRadius` 与 `SequenceDiff` 均内置 Tree-sitter + `rove-search` 近似回退，并在 UI 上通过 `$(info)` 图标+Tooltip 透明标明精度。 |
| **发布包体积超 30 MB 预算（`check-size`）** | 中 | 低 | `Review Canvas` 前端采用零重型框架的轻量原生 SVG/Canvas + TS 打包（压缩后目标 < 150 KB），不引入 Electron/大型图表库，资产计入 `packaging/package-contents.toml`。 |
| **重构折叠误隐藏真实逻辑变更** | 高 | 低 | AST 归一化比对采用严格保守策略（出现任何未解析宏、条件编译差异或非双射改名一律不折叠），并保证任意折叠胶囊单击无损展开。 |
| **`git2` 历史提交与工作区状态不一致** | 中 | 中 | `ReviewRange` 显式区分 `WorkingTree` 与 `Commit(Oid)`；后者所有源码读取严格走 `git2` blob 而非磁盘路径。 |

---

## 4. 验证命令清单（每个 Phase 提交前必跑）

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask check-deps
cargo xtask check-size
cargo xtask licenses --check
powershell -NoProfile -File .github/scripts/check-core-crates.ps1
powershell -NoProfile -File .github/scripts/check-eol.ps1
dotnet build tools/rove-indexer-cs -c Release
```
