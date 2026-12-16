//! Skeleton strings and contribution registrations. The theme comes from `rove_theme::ThemeService` (#10).
use crate::contributions::*;
use rove_base::*;
use rove_i18n::*;
use std::sync::Arc;
// 每个 GPUI 线程按语言共享不可变文案。最后一个使用者退出时释放整张表。
pub(super) fn shared_strings() -> Arc<dyn Strings> {
    use std::{cell::RefCell, sync::Weak};
    thread_local! {
        static ZH: RefCell<Weak<StringTable>> = const { RefCell::new(Weak::new()) };
        static EN: RefCell<Weak<StringTable>> = const { RefCell::new(Weak::new()) };
    }
    let slot = match super::locale::current() {
        super::locale::Locale::Chinese => &ZH,
        super::locale::Locale::English => &EN,
    };
    if let Some(live) = slot.with_borrow(Weak::upgrade) {
        return live;
    }
    let table = Arc::new(strings().unwrap());
    slot.replace(Arc::downgrade(&table));
    table
}

pub fn strings() -> Result<StringTable> {
    let mut t = chinese()?;
    for (k, v) in [
        ("app.title", "Rove"),
        ("app.noUserDir", rove_i18n::zh_cn::APP_NO_USER_DIR),
        ("app.failed", rove_i18n::zh_cn::APP_FAILED),
        ("workbench.explorer", rove_i18n::zh_cn::MENU_EXPLORER),
        (
            "workbench.scanFailed",
            rove_i18n::zh_cn::WORKBENCH_SCAN_FAILED,
        ),
        ("tree.open", "▾ {name}"),
        ("tree.closed", "▸ {name}"),
        (
            "editors.tip.splitRight",
            rove_i18n::zh_cn::EDITORS_TIP_SPLIT_RIGHT,
        ),
        (
            "editors.tip.splitDown",
            rove_i18n::zh_cn::EDITORS_TIP_SPLIT_DOWN,
        ),
        (
            "editors.tip.maximize",
            rove_i18n::zh_cn::EDITORS_TIP_MAXIMIZE,
        ),
        ("editors.tip.restore", rove_i18n::zh_cn::EDITORS_TIP_RESTORE),
        ("editors.tip.unlock", rove_i18n::zh_cn::EDITORS_TIP_UNLOCK),
        ("editors.closeTab", "×"),
        ("editors.pinned", "◆"),
        ("editors.dirty", "●"),
        ("editors.errorBadge", "!"),
        ("editors.index", "{index}"),
        ("editors.markdown", rove_i18n::zh_cn::EDITORS_MARKDOWN),
        (
            "editors.fileMissing",
            rove_i18n::zh_cn::EDITORS_FILE_MISSING,
        ),
        ("editors.fileDenied", rove_i18n::zh_cn::EDITORS_FILE_DENIED),
        (
            "editors.fileUnsupported",
            rove_i18n::zh_cn::EDITORS_FILE_UNSUPPORTED,
        ),
        (
            "editors.invalidLocation",
            rove_i18n::zh_cn::EDITORS_INVALID_LOCATION,
        ),
        (
            "editors.fileUnavailable",
            rove_i18n::zh_cn::EDITORS_FILE_UNAVAILABLE,
        ),
        (
            "editors.sharedFileUnavailable",
            rove_i18n::zh_cn::EDITORS_SHARED_FILE_UNAVAILABLE,
        ),
        ("editors.retry", rove_i18n::zh_cn::COMMON_RETRY),
        ("editors.reveal", rove_i18n::zh_cn::EDITORS_REVEAL),
        // #209：二进制 / 不支持的文本编码（UX_SPEC §3.5）。文案与操作都登记在这里，
        // 错误页不写死；`editors.fileUnsupported` 留给虚拟资源等其他「不受支持」。
        ("editors.fileBinary", rove_i18n::zh_cn::EDITORS_FILE_BINARY),
        ("editors.openAnyway", rove_i18n::zh_cn::EDITORS_OPEN_ANYWAY),
    ] {
        t.register(k, Arc::from(v))?;
    }
    crate::shell::catalog::register_strings(&mut t)?;
    crate::code_view::commands::register_strings(&mut t)?;
    crate::editors::actions::strings(&mut t)?;
    // #14：列表/快速输入的命令标题（它们的命令登记在键位服务的命令表里）、Rove 专有命令与和弦提示。
    crate::list_widget::registry::register_strings(&mut t)?;
    rove_commands::builtin::register_strings(&mut t)?;
    // #36：C# 索引状态的文案。
    crate::index_status::register_strings(&mut t)?;
    crate::outline::registry::register_strings(&mut t)?;
    crate::context_basket::registry::register_strings(&mut t)?;
    crate::outline::structure::register_strings(&mut t)?;
    crate::find::registry::register_strings(&mut t)?;
    // #24：快速打开、命令面板与转到行的标题和提示。
    crate::quick_access::registry::register_strings(&mut t)?;
    // #49：保存失败通知、无法编码字符与关闭确认的模态框、外部修改提示条。
    crate::save::registry::register_strings(&mut t)?;
    // #50：热退出的状态栏提示。
    crate::hotexit::register_strings(&mut t)?;
    // #40：C# 导航交互（空状态、近似提示、悬停卡片、命令标题）。
    crate::nav::registry::register_strings(&mut t)?;
    // #25：搜索视图。
    crate::search::registry::register_strings(&mut t)?;
    // #41：速览窗口的命令标题、标题模板与提示。
    crate::peek::registry::register_strings(&mut t)?;
    // #42：元数据视图的标签标题与悬停提示。
    crate::metadata::registry::register_strings(&mut t)?;
    // #23：资源管理器的空状态、读取失败提示与命令标题。
    crate::explorer::registry::register_strings(&mut t)?;
    // #29：Markdown 预览。
    crate::markdown::registry::register_strings(&mut t)?;
    // #28：欢迎页、最近打开、水印与首选项入口。
    crate::welcome::registry::register_strings(&mut t)?;
    // #22：超大文件提示条、状态栏标记、行索引进度、转到行等待与超长行截断标记。
    crate::large_file::registry::register_strings(&mut t)?;
    // #27：状态栏右侧的文件状态条目与它们的选择器。
    crate::status_items::registry::register_strings(&mut t)?;
    // #60：引用视图的命令标题、标题模板与空状态。
    crate::references::registry::register_strings(&mut t)?;
    crate::navigation_history::register_strings(&mut t)?;
    // #60：转到工作区中的符号的命令标题、占位符与近似说明。
    crate::workspace_symbols::register_strings(&mut t)?;
    // #76：「关于」对话框。
    crate::about::registry::register_strings(&mut t)?;
    // #149：自动更新的命令、状态、提示条与通知。
    crate::update::registry::register_strings(&mut t)?;
    crate::image_preview::registry::register_strings(&mut t)?;
    crate::settings_ui::registry::register_strings(&mut t)?;
    crate::follow_tail::register_strings(&mut t)?;
    crate::review::registry::register_strings(&mut t)?;
    // Singular forms reuse the Chinese source text.
    for (key, text) in [
        (
            "explorer.delete.permanent.single",
            rove_i18n::zh_cn::EXPLORER_DELETE_PERMANENT,
        ),
        (
            "explorer.delete.recycle.single",
            rove_i18n::zh_cn::EXPLORER_DELETE_RECYCLE,
        ),
        (
            "explorer.drop.confirm.single",
            rove_i18n::zh_cn::EXPLORER_DROP_CONFIRM,
        ),
        (
            "explorer.paste.native.single",
            rove_i18n::zh_cn::EXPLORER_PASTE_NATIVE,
        ),
        ("index.time.days.single", rove_i18n::zh_cn::INDEX_TIME_DAYS),
        (
            "peek.referenceCount.single",
            rove_i18n::zh_cn::PEEK_REFERENCE_COUNT,
        ),
        (
            "status.notifications.some.single",
            rove_i18n::zh_cn::STATUS_NOTIFICATIONS_SOME,
        ),
        (
            "search.summary.one.single",
            rove_i18n::zh_cn::SEARCH_SUMMARY_ONE,
        ),
    ] {
        t.register(key, Arc::from(text))?;
    }
    super::locale::translate(t)
}
pub fn message(t: &dyn Strings, key: &str, args: &[(&str, String)]) -> String {
    let m = Message {
        key: key.into(),
        args: args
            .iter()
            .map(|(k, v)| (Arc::from(*k), Arc::from(v.as_str())))
            .collect(),
    };
    tr!(t, &m).expect("registered skeleton string")
}
/// 工作台自带的视图容器、小节、面板与状态栏条目由 #16 的 `shell::catalog` 登记。
pub fn contributions() -> Result<ContributionRegistry> {
    let mut r = ContributionRegistry::default();
    crate::shell::catalog::register_contributions(&mut r)?;
    crate::outline::registry::register_contributions(&mut r)?;
    crate::context_basket::registry::register_contributions(&mut r)?;
    // #27：状态栏右侧的六个文件状态条目。
    crate::status_items::registry::register_contributions(&mut r)?;
    // #36：C# 索引状态条目与索引详情面板。
    crate::index_status::register_contributions(&mut r)?;
    // #25：搜索视图容器里的结果小节。
    crate::search::registry::register_contributions(&mut r)?;
    // #29：编辑器标题栏的“显示源码 / 显示预览”按钮。
    crate::markdown::registry::register_contributions(&mut r)?;
    // #22：文件大小标记与行索引进度（状态栏右侧）。
    crate::large_file::registry::register_contributions(&mut r)?;
    // #60：面板里的「引用」视图（与「问题」并列，UX_SPEC §1.4）。
    crate::references::registry::register_contributions(&mut r)?;
    crate::navigation_history::register_contributions(&mut r)?;
    crate::image_preview::registry::register_contributions(&mut r)?;
    crate::follow_tail::register_contributions(&mut r)?;
    crate::review::registry::register_contributions(&mut r)?;
    Ok(r)
}
