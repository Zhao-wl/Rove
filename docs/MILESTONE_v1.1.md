# v1.1.0 深度代码阅读与工程理解

[GitHub 里程碑](https://github.com/Zhao-wl/Rove/milestone/10) · [认领总览](https://github.com/Zhao-wl/Rove/issues/429) · [升级基线 v1.0.1](https://github.com/Zhao-wl/Rove/releases/tag/v1.0.1)

本版让读者能从 Unity 对象定位脚本，沿 C# 调用关系找到写入点，再对照文件变化。正式范围共 26 张任务票，含集成与升级验收。另有 5 张弹性票。规划票 #429 仅跟踪文档，关闭后仍可从本页认领。

## 如何认领

1. 先读 [AGENTS.md](https://github.com/Zhao-wl/Rove/blob/main/AGENTS.md)、[拆分规则](https://github.com/Zhao-wl/Rove/blob/main/docs/issues/README.md) §0 和目标票正文。表中批次表示最早可开始的顺序，各线独立推进。核实自身前置票已关闭、实现已合入 main，确认无人认领再指派给自己。旧票保留原验收条件。
2. 从最新 main 创建 `issue/<编号>-<短名>`。一票一分支一 PR，标题以 `[#编号]` 开头，正文写 `Closes #编号` 并逐项提供验收证据。依赖合入后复核并更新下游的 blocked 或 ready 标签。
3. P0 优先，P1 和 P2 依表中范围执行。每条任务以票内负责模块为边界。共享契约先单独合并，工作台组装、命令和文案登记只追加。对接时先同步 main，再回归入口与骨架用例。

## 正式范围

优先并行启动 A1（C# 关系契约）、B1/B2（Unity 文本与 GUID）、C1（差异模型）和 D1（布局）。A0、E 线与 F0 可独立推进。D4 与 A5 分别负责结果保存和查询筛选，共享引用视图的改动需相互回归。

### 第 1 批 · 基础能力与独立任务

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| A0 [#419 Unity 缺少 .csproj 的引导与空索引恢复](https://github.com/Zhao-wl/Rove/issues/419) | P0 | 无新增依赖 |
| A1 [#430 C# 调用、读写与继承关系的索引契约](https://github.com/Zhao-wl/Rove/issues/430) | P0 | 无新增依赖 |
| B1 [#431 Unity 文本资产对象表与本文件引用解析](https://github.com/Zhao-wl/Rove/issues/431) | P0 | 无新增依赖 |
| B2 [#433 Unity GUID 映射与增量失效](https://github.com/Zhao-wl/Rove/issues/433) | P0 | 无新增依赖 |
| C1 [#432 只读文件比较的数据模型与差异计算](https://github.com/Zhao-wl/Rove/issues/432) | P0 | 无新增依赖 |
| D1 [#434 辅助侧边栏与工作区布局恢复](https://github.com/Zhao-wl/Rove/issues/434) | P0 | 无新增依赖 |
| D2 [#435 已打开编辑器列表](https://github.com/Zhao-wl/Rove/issues/435) | P1 | 无新增依赖 |
| D3 [#437 跨文件书签与分组](https://github.com/Zhao-wl/Rove/issues/437) | P1 | 无新增依赖 |
| D4 [#436 固定多组搜索和引用结果](https://github.com/Zhao-wl/Rove/issues/436) | P1 | 无新增依赖 |
| E1 [#438 中键自动滚动](https://github.com/Zhao-wl/Rove/issues/438) | P1 | 无新增依赖 |
| E2 [#439 不可见字符、易混淆字符与异常行终止符提示](https://github.com/Zhao-wl/Rove/issues/439) | P1 | 无新增依赖 |
| E3 [#68 中英文界面与语言切换](https://github.com/Zhao-wl/Rove/issues/68) | P1 | 无新增依赖 |
| E4 [#152 XML、YAML、Markdown 着色一致率](https://github.com/Zhao-wl/Rove/issues/152) | P1 | 无新增依赖 |
| E5 [#291 软换行移动行对照与必要修复](https://github.com/Zhao-wl/Rove/issues/291) | P2 | 无新增依赖 |
| F0 [#364 Windows Debug 着色器路径修复](https://github.com/Zhao-wl/Rove/issues/364) | P1 | 无新增依赖 |

### 第 2 批 · 功能接入

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| A2 [#444 生成 C# 关系索引并兼容旧缓存](https://github.com/Zhao-wl/Rove/issues/444) | P0 | [#430](https://github.com/Zhao-wl/Rove/issues/430) |
| A3 [#441 C# 类型层级双向浏览](https://github.com/Zhao-wl/Rove/issues/441) | P0 | [#430](https://github.com/Zhao-wl/Rove/issues/430) |
| A6 [#440 索引状态、覆盖范围与重建入口](https://github.com/Zhao-wl/Rove/issues/440) | P0 | [#419](https://github.com/Zhao-wl/Rove/issues/419) |
| B3 [#442 Unity GameObject 层级、组件树与 fileID 跳转](https://github.com/Zhao-wl/Rove/issues/442) | P0 | [#431](https://github.com/Zhao-wl/Rove/issues/431) |
| B4 [#443 跨资产 GUID 与 MonoBehaviour 脚本跳转](https://github.com/Zhao-wl/Rove/issues/443) | P0 | [#431](https://github.com/Zhao-wl/Rove/issues/431)、[#433](https://github.com/Zhao-wl/Rove/issues/433) |
| C2 [#445 只读双栏 Diff、任意两文件与已保存版本比较](https://github.com/Zhao-wl/Rove/issues/445) | P0 | [#432](https://github.com/Zhao-wl/Rove/issues/432) |

### 第 3 批 · 调用、筛选与 Git 比较

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| A4 [#453 C# 调用层级与调用点预览](https://github.com/Zhao-wl/Rove/issues/453) | P0 | [#444](https://github.com/Zhao-wl/Rove/issues/444) |
| A5 [#450 引用读写分类与文件、目录、角色筛选](https://github.com/Zhao-wl/Rove/issues/450) | P0 | [#444](https://github.com/Zhao-wl/Rove/issues/444) |
| C3 [#451 只读比较当前文件与本地 Git HEAD](https://github.com/Zhao-wl/Rove/issues/451) | P1 | [#445](https://github.com/Zhao-wl/Rove/issues/445) |

### 第 4 批 · 集成验收

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| F1 [#454 双 Unity 工程集成验收与性能回归](https://github.com/Zhao-wl/Rove/issues/454) | P0 | [#441](https://github.com/Zhao-wl/Rove/issues/441)、[#453](https://github.com/Zhao-wl/Rove/issues/453)、[#450](https://github.com/Zhao-wl/Rove/issues/450)、[#440](https://github.com/Zhao-wl/Rove/issues/440)、[#442](https://github.com/Zhao-wl/Rove/issues/442)、[#443](https://github.com/Zhao-wl/Rove/issues/443)、[#451](https://github.com/Zhao-wl/Rove/issues/451)、[#434](https://github.com/Zhao-wl/Rove/issues/434)、[#435](https://github.com/Zhao-wl/Rove/issues/435)、[#437](https://github.com/Zhao-wl/Rove/issues/437)、[#436](https://github.com/Zhao-wl/Rove/issues/436)、[#438](https://github.com/Zhao-wl/Rove/issues/438)、[#439](https://github.com/Zhao-wl/Rove/issues/439)、[#68](https://github.com/Zhao-wl/Rove/issues/68)、[#152](https://github.com/Zhao-wl/Rove/issues/152)、[#291](https://github.com/Zhao-wl/Rove/issues/291)、[#364](https://github.com/Zhao-wl/Rove/issues/364) |

### 第 5 批 · 升级与分发验收

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| F2 [#455 v1.0.1 升级到 v1.1.0 与分发验收](https://github.com/Zhao-wl/Rove/issues/455) | P0 | [#454](https://github.com/Zhao-wl/Rove/issues/454) |

## 弹性范围

按依赖认领。冻结候选时，已合入的功能追加到 F1 回归，未完成项移至后续版本，不阻塞 F1 或 F2。

| 任务 | 优先级 | 认领前须完成 |
|---|---|---|
| X1 [#446 Unity 资源反向引用与脚本挂载查询](https://github.com/Zhao-wl/Rove/issues/446) | P1 | [#431](https://github.com/Zhao-wl/Rove/issues/431)、[#433](https://github.com/Zhao-wl/Rove/issues/433) |
| X2 [#448 导航历史面板](https://github.com/Zhao-wl/Rove/issues/448) | P1 | 无新增依赖 |
| X3 [#452 保存快照、本地历史与历史版本比较](https://github.com/Zhao-wl/Rove/issues/452) | P1 | [#445](https://github.com/Zhao-wl/Rove/issues/445) |
| X4 [#447 视图跨侧栏拖动与重排](https://github.com/Zhao-wl/Rove/issues/447) | P1 | [#434](https://github.com/Zhao-wl/Rove/issues/434) |
| X5 [#449 搜索结果编辑器](https://github.com/Zhao-wl/Rove/issues/449) | P2 | [#436](https://github.com/Zhao-wl/Rove/issues/436) |

## 验收与边界

- F1 在同一候选上验证中型与大型 Unity 工程，记录 SHA、组件版本、CI、准确率、内存、耗时和实窗证据。真实项目路径只通过环境变量传入。缺环境的跳过项单列，不能计入通过。
- [#427](https://github.com/Zhao-wl/Rove/pull/427) 已合入，随版回归 Markdown 默认预览与文件树定位。[#392](https://github.com/Zhao-wl/Rove/issues/392) 和 [#401](https://github.com/Zhao-wl/Rove/issues/401) 保留历史验收记录，[#348](https://github.com/Zhao-wl/Rove/issues/348) 专项维持暂停。F2 记录从 v1.0.1 升级的独立证据，由维护者决定发布。
- 仅解析文本序列化资产，调用关系按静态语义展示。Git 仅做本地只读比较。运行时仅更新模块允许联网，不读取 `.gitignore`。
- 完整 Variant 继承、二进制资产、图形键位编辑、XML 联动编辑、编辑器内拖放、内嵌提示和复杂重构留待后续评估。行内 Diff 暂不列入本版双栏比较验收。
