//! rove-lang-cs: C# 语言智能。
//!
//! 目前包含 L2 语义索引的读取与查询（索引由 `tools/rove-indexer-cs` 生成，格式见
//! `docs/CS_INDEX_FORMAT.md`）。索引文件整体内存映射，查询零拷贝：
//! - 定义跳转：文件内出现位置二分查找 → 符号 → 定义位置
//! - 查找引用：符号 → 预排序的出现位置区间

pub mod index;

pub use index::{CsIndex, Location, Occurrence, Role, SymbolRecord};

// Keep query contracts namespaced: storage exports above (notably Location) remain
// separate from navigation targets and coordinate units; avoid wildcard re-exports.
pub mod query;

// #36：索引生命周期与状态（缓存目录、预读、原子替换、进程管理、状态机）。
pub mod lifecycle;

// #37 L1 快速声明索引（tree-sitter）。
pub mod l1;

// #38 查询路由：L2 / L1 / L0 的选择、未保存修改的位置映射，实现 query::CsQueries。
pub mod router;

// #35 增量索引：覆盖层日志的读取、“基础索引 + 覆盖层”的合并查询视图。
pub mod overlay;

// #42 元数据视图：文档标识、内容、showDocs 与行号换算。
pub mod metadata_view;

// #59 C# 语义高亮：符号种类 + 修饰符 → VS Code 标准语义 token。
pub mod semantic;

// #430: separate from the live navigation API until the v4 rollout.
pub mod relations;
