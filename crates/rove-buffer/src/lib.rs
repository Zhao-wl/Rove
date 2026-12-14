//! rove-buffer：不可变文本快照、文档元信息与打开文件的加载路径。
//!
//! 冻结的跨 issue 接口在 [`contracts`]（#1）；本 crate 提供它们的正式实现：
//!
//! - [`RopeText`]：基于 `ropey` 的 [`TextSource`]，负责行与 UTF-8/UTF-16 坐标转换；
//! - [`open_path`] / [`open_bytes`]：编码识别（BOM、自动识别与候选编码）、解码、
//!   换行符统计与元信息；
//! - [`settings`]：`files.encoding` 等三个设置键的登记与默认值读取。
//!
//! - [`open_file`]（#8）：按文件大小分级（[`size`]）；超大文件走 [`MappedText`]
//!   （内存映射 + 分块行索引 + 追加内容的增量索引）。
//!
//! - [`edit`]（#46）：编辑事务、撤销重做、选区、单词边界、剪贴板语义与改写事务。
//!
//! - [`save`]（#49）：原样写回（编码、BOM、混合换行）、原子写入、保存冲突、外部修改与自动重载。
//!
//! - [`hotexit`]（#50）：按编辑去抖的持续备份、启动时的恢复、退出标记与本地崩溃日志。
//!
//! 不包含文件监听（#15）与界面（#22、#27）。

pub mod contracts;
pub use contracts::*;

mod decode;
mod open;
pub mod settings;
mod text;

pub use decode::Detection;
pub use open::{open_bytes, open_path, LoadOptions, LoadedText};
pub use text::RopeText;

mod line_index;
mod mapped;
pub mod size;

pub use mapped::{MappedText, Reload, INDEX_CHUNK_BYTES, SYNC_INDEX_BYTES};
pub use open::{open_file, open_follow_file, FileText, OpenedFile};
pub use size::{disabled_features, session_toggle_allowed, ReducedFeature, SizePolicy};

// #46 编辑核心：事务、撤销重做、选区、单词边界、剪贴板语义与改写事务。
pub mod edit;

// #49 保存与外部修改：编码保持、原子写入、占用重试、冲突、自写去重、外部修改与自动重载。
pub mod save;

// #50 热退出与崩溃恢复：持续备份、启动恢复、退出标记与本地崩溃日志。
pub mod hotexit;

// #432 只读行比较与两侧坐标映射。
pub mod diff;
