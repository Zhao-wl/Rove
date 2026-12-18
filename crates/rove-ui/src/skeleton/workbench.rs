use super::{
    appearance,
    text::{FileDocuments, StaticPageSource},
};
use crate::{
    code_view::{
        self, CodeView, CodeViewEvent, CodeViewServices, Reveal, ScrollPosition, Selection,
    },
    documents::{EditorGroupId, OpenDocuments, OpenOptions, OpenSource},
    editors::{
        actions as editor_actions,
        settings::{EditorKind, EditorSettings},
        syntax::SyntaxJob,
        Axis, Content, Direction, EditorService, Layout, OpenJob, Tab, TabId, TabReveal, ViewState,
    },
    list_widget::widget::{ListWidget, RowHeight},
    lists::ListModel,
    shell::{
        self,
        catalog::{CONTAINER_FACTORY, FILE_VIEW, PROBLEMS, STATUS_FACTORY},
        feedback::Reason,
        layout::LayoutStore,
        Shell, ShellHost,
    },
};
use gpui::{
    div, point, prelude::*, px, relative, rgba, size, AnyElement, App, Application, Bounds,
    Context, Entity, FocusHandle, Focusable, Hsla, IntoElement, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
#[cfg(test)]
use rove_base::Line;
use rove_base::{
    Cancellation, DocumentId, Error, Position, Resource, Result as CoreResult, TextRange, Value,
    Version, WorkspacePath,
};
use rove_buffer::{Document, ReadOnlyReason};
use rove_commands::{center::CommandCenter, CommandExecutor, CommandRegistry, Invocation};
use rove_config::{Key, Scope, Settings, SettingsChange};
use rove_i18n::{Message, Strings};
use rove_syntax::highlight::{SyntaxDocuments, TreeSitterSyntax};
use rove_theme::{Color, Theme};
use rove_workspace::{EntryKind, FileEvent, Workspace};
// #36：C# 索引生命周期与状态。
use crate::index_status::{self, IndexStatusController, Reaction};
use rove_lang_cs::lifecycle::{
    IndexLifecycle, IndexStatus, LifecycleConfig, ProcessBuilder, SourceChange,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

// #47：可编辑代码视图与 #49 保存控制器的窗口装配。
mod edit_host;
// #50：热退出与崩溃恢复（持续备份、启动恢复、退出标记）的窗口装配。
#[cfg(test)]
mod edit_tests;
mod editor_panes;
mod open_editors;

#[cfg(test)]
fn tree_row(cx: &mut gpui::VisualTestContext, i: usize) -> gpui::Point<gpui::Pixels> {
    let tree = cx.debug_bounds("explorer-tree").expect("visible file tree");
    tree.origin + point(px(80.), px(12. + 24. * i as f32))
}

#[cfg(test)]
fn click_tree_row(cx: &mut gpui::VisualTestContext, i: usize) {
    let position = tree_row(cx, i);
    cx.simulate_click(position, gpui::Modifiers::default());
}
mod hotexit_host;
#[cfg(test)]
mod hotexit_tests;
// #23：资源管理器（文件树）的装配。
#[cfg(test)]
mod editor_tests;
mod explorer_file_ops;
mod explorer_host;
mod explorer_path_host;
#[cfg(test)]
mod explorer_tests;
#[cfg(test)]
mod find_tests;
// #48：替换入口的集成测试。
mod outline_host;
#[cfg(test)]
mod outline_tests;
mod quick_access_host;
#[cfg(test)]
mod quick_access_tests;
#[cfg(test)]
mod replace_tests;
// #40：C# 导航交互（转到定义 / 实现、悬停、Ctrl+点击、语义同名高亮）。
#[cfg(test)]
mod nav_cases_tests;
mod nav_host;
// #59：C# 语义着色与不生效预处理置灰的装配。
#[cfg(test)]
mod nav_tests;
mod reference_lens_host;
mod semantic_host;
#[cfg(test)]
mod semantic_tests;
// #42：元数据视图（外部符号的只读视图）的装配与入口测试。
mod metadata_host;
#[cfg(test)]
mod metadata_tests;
// #41：速览窗口的装配与入口测试。
mod peek_host;
#[cfg(test)]
mod peek_tests;
mod pinned_results;
#[cfg(test)]
#[path = "workbench_readonly_tests.rs"]
mod readonly_tests;
mod replacement_host;
mod search_host;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod workspace_replace_tests;
// #27：状态栏右侧的文件状态条目（行列、缩进、编码、换行符、语言模式、只读 / 超大文件）。
mod status_host;
#[cfg(test)]
mod status_tests;
mod structured_host;
mod structured_problems;
// #29：Markdown 预览（WebView2 实例、渲染、命令、滚动同步）的装配与入口测试。
mod markdown_host;
#[cfg(test)]
mod markdown_tests;
// #22：超大文件与超长行的界面（提示条、状态栏、索引进度、转到行等待、流式查找、截断标记）。
mod large_file_host;
#[cfg(test)]
mod large_file_tests;
mod tail_host;
#[cfg(all(test, windows))]
mod tail_native_probe;
mod tail_read;
mod tail_state;
// #60：侧边「引用」视图（面板）与 references-view.* 命令。
mod file_compare;
mod history_panel;
#[cfg(test)]
mod nav_extra_tests;
mod references_host;
#[cfg(test)]
mod references_tests;
pub use markdown_host::MarkdownSnapshot;
#[cfg(test)]
mod smart_selection_tests;
#[cfg(test)]
mod syntax_tests;
// #76：「关于」对话框（版本 / 提交号 / 构建日期 / gpui / 索引组件，可复制）的装配。
mod about_host;
#[cfg(test)]
mod about_tests;
// #149：自动更新（检查 / 下载 / 提示重启 / 静默安装）的装配。
mod update_host;
#[cfg(test)]
mod update_tests;
// #28：欢迎页、最近打开、启动参数与首选项入口（设置、键位、颜色主题、齿轮菜单）的装配。
mod image_host;
mod settings_host;
#[cfg(all(test, windows))]
mod settings_native_probe;
mod welcome_host;
#[cfg(test)]
mod welcome_tests;
// #31：M1 集成验收——场景清单里可自动化的部分跑在真实 Unity 项目上（环境变量缺失时跳过）。
#[cfg(test)]
mod acceptance_tests;
// #44：M2 集成验收——精确度标记的传递链、索引原子替换时的三个视图、降级路径与界面 / 查询层一致性。
#[cfg(test)]
mod m2_acceptance_tests;
// #51：M3 集成验收——编辑 → 高亮 / 大纲 / 面包屑 / 索引精确度的链路、只读文档的保存入口、
// 外部修改风暴在窗口里的表现，以及真实 Unity 项目文件在窗口里的字节级往返。
#[cfg(test)]
mod m3_acceptance_tests;
// #150：v0.1 发布候选的集成验收——提前条目（多光标 / 自动编辑 / 粘性滚动 / 软换行 / 导航补全）
// 与 M1–M3 叠在一起时的接缝。
#[cfg(test)]
mod v01_acceptance_tests;
// #209：二进制文件的错误页与「仍然打开」（拒绝 → 仍然打开 → 显示的整条链路）。
#[cfg(test)]
mod binary_tests;
// #150：「可交互」冷启动埋点（`cargo xtask startup` 用，默认关闭）。
mod basket_host;
mod basket_menu;
#[cfg(test)]
mod basket_tests;
mod basket_view;
mod bookmarks;
mod link_host;
mod review_host;
#[cfg(test)]
mod review_tests;
mod startup_probe;
// 代码视图（#19）的字号与行高来自 editor.fontSize / editor.lineHeight，
// 窗口缩放（#16）在 `zoom_changed` 里乘到选项上；骨架不再自己定义常量。
fn color(c: Color) -> Hsla {
    rgba(((c.0 as u32) << 24) | ((c.1 as u32) << 16) | ((c.2 as u32) << 8) | c.3 as u32).into()
}

/// What a code view currently displays: a tab's document at one text version.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    tab: TabId,
    document: DocumentId,
    version: Version,
}

/// One code view of an editor group. Syntax colouring, bracket matching, occurrences and
/// folding live in the code view itself (#20); the host only hands it snapshots and state.
struct CodeSlot {
    code: Entity<CodeView>,
    /// #21：包住代码视图并在右上角浮出查找条。
    find: Entity<crate::find::host::FindHost>,
    shown: Option<Shown>,
    /// #47：已装上编辑入口的文档。
    edit_doc: Option<DocumentId>,
    structured_mark: Option<(DocumentId, Version, Option<Color>)>,
    _events: gpui::Subscription,
}

/// Each editor group owns one code view; the in-group side-by-side editor
/// (`splitEditorInGroup`) adds a second one for the same tab.
struct GroupViews {
    primary: CodeSlot,
    secondary: Option<CodeSlot>,
}

/// See [`Workbench::read_only_of`].
fn read_only_for(
    overrides: &BTreeMap<DocumentId, bool>,
    document: &Document,
) -> Arc<[ReadOnlyReason]> {
    let base = code_view::presented_read_only(&document.metadata.read_only);
    // 超大文件与元数据视图（#42）的只读不能在会话中解除。
    let huge = base.contains(&ReadOnlyReason::HugeFile) || base.contains(&ReadOnlyReason::Metadata);
    match overrides.get(&document.id) {
        Some(false) if !huge => Arc::from([]),
        Some(true) if base.is_empty() => Arc::from([ReadOnlyReason::Session]),
        _ => base.into(),
    }
}

fn selection_of(state: &ViewState) -> Selection {
    match &state.selection {
        Some(range) if range.start() == state.cursor => Selection::new(range.end(), range.start()),
        Some(range) => Selection::new(range.start(), range.end()),
        None => Selection::caret(state.cursor),
    }
}

fn apply_zoom(code: &mut CodeView, zoom: f64, cx: &mut Context<CodeView>) {
    code.reload_options(cx);
    let mut options = code.options().clone();
    options.font_size *= zoom;
    // 0 表示按字号自动计算，乘以系数仍是 0。
    options.line_height_setting *= zoom;
    code.set_options(options, cx);
}

/// 骨架窗口：工作台（标题栏、活动栏、侧边栏、面板、状态栏、反馈）由 #16 的 `shell` 提供，
/// 编辑器组网格、标签与打开文档服务由 #17 的 `editors` 提供，每个组的正文是 #19 的代码视图。
pub struct Workbench {
    /// #23：资源管理器（“文件夹”小节，见 `explorer_host.rs`）。
    explorer: Entity<crate::explorer::view::ExplorerView>,
    explorer_events: Option<rove_base::Subscription>,
    /// 自动定位最近一次处理的活动标签。
    explorer_revealed: Option<TabId>,
    file_operations: explorer_file_ops::FileOperations,
    editor: EditorService,
    root: PathBuf,
    basket: basket_host::WindowBasket,
    bookmarks: bookmarks::Bookmarks,
    views: BTreeMap<EditorGroupId, GroupViews>,
    /// The group whose code view last received keyboard focus from the editor area.
    focus_group: Option<EditorGroupId>,
    /// 拖动标签时光标所在的编辑器组与落点（`None` 方向 = 移进这个组，否则在那一侧拆分）。
    tab_drop: Option<(EditorGroupId, Option<Direction>)>,
    trace_switch: bool,
    switch_started: Option<(TabId, Instant)>,
    theme: Arc<dyn Theme>,
    strings: Arc<dyn Strings>,
    locale: super::locale::Locale,
    shell: Shell,
    /// #14 command table shared with the keybinding service (`crate::keys`).
    commands: Arc<CommandCenter>,
    focus: FocusHandle,
    /// 工作区扫描次数（缩放等界面操作不得触发重新扫描）。
    scans: u32,
    scan_failed: bool,
    workspace_events: Option<rove_base::Subscription>,
    started: Instant,
    first_frame: bool,
    /// #104：应用唯一的设置服务实例；工作台、主题、代码视图、打开服务与工作区扫描共用。
    settings: Arc<dyn Settings>,
    /// 同一个主题服务的具体类型：读取当前主题的明暗。
    theme_service: Arc<rove_theme::ThemeService>,
    settings_events: Option<rove_base::Subscription>,
    theme_events: Option<rove_base::Subscription>,
    /// #36：C# 索引的生命周期与状态栏条目。
    index: IndexStatusController,
    feedback_events: Option<rove_base::Subscription>,
    /// #26：大纲小节、面包屑与转到符号的状态（见 `outline_host.rs`）。
    outline: crate::outline::view::Outline,
    /// 最近一次扫描得到的工作区（面包屑的文件选择器列出目录条目）。
    workspace: Option<Arc<dyn Workspace>>,
    /// "Toggle read-only in this session" per document: `true` read-only, `false` writable.
    readonly_overrides: BTreeMap<DocumentId, bool>,
    /// #21：窗口内所有查找条共享的选项、上次的查找文本与历史。
    find_shared: crate::find::host::SharedFind,
    /// #24：快速打开与命令面板的状态（见 `quick_access_host.rs`）。
    quick: quick_access_host::QuickAccess,
    /// #40：C# 导航（查询路由、悬停、同名高亮、符号导航模式，见 `nav_host.rs`）。
    nav: nav_host::Nav,
    /// #59：C# 语义着色与不生效预处理置灰（见 `semantic_host.rs`）。
    semantic: semantic_host::SemanticState,
    /// #25：全局搜索视图（见 `search_host.rs`）。
    search: Entity<crate::search::view::SearchView>,
    workbench_session_path: Option<PathBuf>,
    /// #41：各代码视图上的速览窗口、查询服务与外部符号片段登记点（见 `peek_host.rs`）。
    peek: peek_host::Peeks,
    /// #42：元数据视图的文档加载器与重新载入入口（见 `metadata_host.rs`）。
    metadata: metadata_host::MetadataHost,
    /// #47：可保存文件、保存控制器、外部修改与关闭确认（见 `edit_host.rs`）。
    editing: edit_host::Editing,
    /// #29：窗口唯一的 Markdown 预览实例与状态（见 `markdown_host.rs`）。
    markdown: markdown_host::MarkdownPreview,
    markdown_groups: markdown_host::MarkdownGroups,
    images: image_host::ImagePanels,
    /// #28：欢迎页、最近打开与首选项入口（见 `welcome_host.rs`）。
    welcome: welcome_host::Welcome,
    settings_view: Option<Entity<crate::settings_ui::view::SettingsView>>,
    settings_focus_requested: bool,
    settings_notice_shown: bool,
    /// #28：本窗口有没有打开文件夹。空窗口显示欢迎页，资源管理器显示空状态（UX_SPEC §6.3）。
    has_folder: bool,
    /// #22：超大文件提示条 / 状态栏 / 索引进度 / 转到行等待 / 超长行临时标签（见 `large_file_host.rs`）。
    large_files: large_file_host::LargeFiles,
    follow_tail: tail_host::FollowTail,
    /// #27：状态栏右侧条目的快照、选择器与会话内覆盖（见 `status_host.rs`）。
    status: status_host::StatusItems,
    structured: crate::outline::structure::State,
    problem_panel: structured_problems::Panel,
    /// #50：热退出的备份服务、待恢复的备份与退出标记（见 `hotexit_host.rs`）。
    hotexit: hotexit_host::HotExit,
    /// #52：`addCursorsAtSearchResults` 要放的多光标；目标文件显示出来之后才写进代码视图
    /// （打开本身会先按 #17 的 `OpenOptions::selection` 放一个单选区）。
    pub(super) pending_cursors: Option<(Resource, Vec<rove_base::TextRange>)>,
    /// #60：侧边「引用」视图的结果、历史与面板列表（见 `references_host.rs`）。
    references: references_host::References,
    pins: pinned_results::PinnedResults,
    comparison: file_compare::Panel,
    history_panel: history_panel::Panel,
    reference_lenses: reference_lens_host::ReferenceLenses,
    /// #76：「关于」对话框的状态（见 `about_host.rs`）。
    about: about_host::About,
    /// #149：自动更新服务与调度（见 `update_host.rs`）。
    updates: update_host::Updates,
    replacement: replacement_host::ReplacementBatch,
    review: review_host::ReviewHost,
}
impl Workbench {
    /// 布局按工作区持久化到用户数据目录；单元测试不写用户目录。
    /// 使用只读的 VS Code 默认设置（测试与嵌入用）；应用入口用 [`Workbench::with_settings`]。
    pub fn new(root: PathBuf, started: Instant, cx: &mut Context<Self>) -> Self {
        let store = if cfg!(test) {
            LayoutStore::disabled()
        } else {
            LayoutStore::for_workspace(&root)
        };
        Self::with_store(root, started, store, cx)
    }
    /// #28：没有打开文件夹的空窗口。显示欢迎页，资源管理器显示空状态。
    pub fn empty(started: Instant, cx: &mut Context<Self>) -> Self {
        let store = if cfg!(test) {
            LayoutStore::disabled()
        } else {
            LayoutStore::for_workspace(std::path::Path::new(""))
        };
        Self::with_store(PathBuf::new(), started, store, cx)
    }
    pub fn with_store(
        root: PathBuf,
        started: Instant,
        store: LayoutStore,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = crate::app_settings::defaults_only();
        Self::build(
            root,
            started,
            store,
            settings,
            EditorSettings::default(),
            cx,
        )
    }
    /// 用应用的设置服务建窗口（#104）：同一个实例传给工作台、主题、代码视图、打开服务与
    /// 工作区扫描，并订阅它的变更做热加载。
    pub fn with_settings(
        root: PathBuf,
        started: Instant,
        store: LayoutStore,
        settings: Arc<dyn Settings>,
        cx: &mut Context<Self>,
    ) -> CoreResult<Self> {
        let editor = EditorSettings::read(&*settings)?;
        let session_path = store.workbench_session_path();
        let mut view = Self::build(root, started, store, settings, editor, cx);
        if let Some(service) = cx
            .try_global::<crate::settings_ui::SharedSettings>()
            .map(|shared| shared.0.clone())
        {
            view.watch_settings_problems(service, cx);
        }
        // #36：应用入口按设置启动 C# 索引（测试入口 `new` 不启动，条目不显示）。
        view.start_index(cx);
        theme_host::attach(&mut view, cx);
        // #50：应用入口才碰用户目录里的备份；测试显式调用 `start_hot_exit_in`，不写用户目录
        //（与上面的 `LayoutStore::disabled()` 同一套做法）。
        if !cfg!(test) {
            view.start_hot_exit(cx);
            // #149：按 `rove.update.mode` 建更新服务。**这里不联网**：第一次检查排在
            // 首帧之后（`start_update_checks`），冷启动预算不受影响。
            view.start_updates(cx);
        }
        view.restore_workbench_session(session_path, cx);
        Ok(view)
    }

    fn build(
        root: PathBuf,
        started: Instant,
        store: LayoutStore,
        services: Arc<dyn Settings>,
        settings: EditorSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let locale = super::locale::select(&*services, cx);
        let owner = cx.entity().downgrade();
        let app = cx.to_async();
        let background = cx.background_executor().clone();
        let schedule = move |job: OpenJob| {
            let OpenJob { id, task } = job;
            let read = background.spawn(task);
            let progress = background.timer(Duration::from_millis(100));
            let loading_owner = owner.clone();
            app.spawn(async move |cx| {
                progress.await;
                let _ = loading_owner.update(cx, |view, cx| {
                    if view.editor.slow(id) {
                        cx.notify();
                    }
                });
            })
            .detach();
            let owner = owner.clone();
            app.spawn(async move |cx| {
                let result = read.await;
                let _ = owner.update(cx, |view, cx| {
                    if view.editor.finish(id, result) {
                        // Ready is reported once the location is in the group's code view.
                        view.sync_views(cx);
                        view.editor.flush_ready();
                        cx.notify();
                    }
                });
            })
            .detach();
        };
        // #132：打开文档服务同步完成一次打开（目标文件已打开）时，让窗口在最近的一次前台任务里重绘。
        let wake_owner = cx.entity().downgrade();
        let wake_app = cx.to_async();
        let wake = move || {
            let owner = wake_owner.clone();
            wake_app
                .spawn(async move |cx| {
                    let _ = owner.update(cx, |_, cx| cx.notify());
                })
                .detach();
        };
        let syntax_owner = cx.entity().downgrade();
        let syntax_app = cx.to_async();
        let syntax_background = cx.background_executor().clone();
        let schedule_syntax = move |job: SyntaxJob| {
            let SyntaxJob {
                document,
                generation,
                task,
            } = job;
            let analysis = syntax_background.spawn(task);
            let owner = syntax_owner.clone();
            syntax_app
                .spawn(async move |cx| {
                    let result = analysis.await;
                    let _ = owner.update(cx, |view, cx| {
                        let changed = result
                            .as_ref()
                            .ok()
                            .and_then(|update| update.changed_lines.clone());
                        if view.editor.finish_syntax(document, generation, result) {
                            view.refresh_syntax(document, changed, cx);
                        }
                    });
                })
                .detach();
        };
        let find_history = store.find_history_path();
        let bookmarks = bookmarks::Bookmarks::new(&store, &root, cx);
        // #28：空窗口（没有打开文件夹）。
        let has_folder = !root.as_os_str().is_empty();
        let store_for_welcome = store.clone();
        let shell = Shell::new(
            &root,
            appearance::contributions().unwrap(),
            services.clone(),
            store,
            cx,
        );
        // #10 的主题服务同时供给骨架与代码视图（#19）；登记表补上代码视图用到的 P1 颜色键（#20）。
        let theme_service = rove_theme::ThemeService::with_catalog_in_semantic_scope(
            services.clone(),
            rove_theme::ThemeCatalog::builtin(),
            Arc::new(code_view::colors::theme_registry()),
            Scope {
                language: Some(code_view::semantic::LANGUAGE.into()),
            },
        );
        let theme: Arc<dyn Theme> = theme_service.clone();
        let size = settings.size;
        let outline = Self::new_outline(theme.clone(), &services, cx);
        let nav = nav_host::Nav::new(
            &root,
            &*services,
            theme.as_ref(),
            theme_service.current().kind(),
        );
        let search = Self::new_search(root.clone(), services.clone(), theme.clone(), cx);
        // #42：元数据视图是一份普通的虚拟文档，由文档加载器按资源名生成。
        // #28：欢迎页是一份空的虚拟文档；它的来源排在 #42 的元数据视图前面（资源名不重叠）。
        // #22 的超长行临时标签也是虚拟文档，串在元数据加载器前面。
        let metadata_loader = Arc::new(crate::metadata::MetadataLoader::new(nav.views.clone()));
        let large_files = large_file_host::LargeFiles::new(metadata_loader.clone());
        let follow_tail = tail_host::FollowTail::default();
        let metadata = metadata_host::MetadataHost::with_loader(
            FileDocuments::new(root.clone(), services.clone())
                .with_size_policy(size)
                .with_virtual_source(Arc::new(StaticPageSource(
                    crate::welcome::registry::RESOURCE,
                )))
                .with_virtual_source(Arc::new(StaticPageSource(
                    crate::settings_ui::registry::RESOURCE,
                )))
                .with_virtual_source(Arc::new(StaticPageSource(
                    crate::review::registry::CANVAS_RESOURCE,
                )))
                .with_virtual_source(follow_tail.previews.clone()),
            metadata_loader,
            large_files.long_lines.clone(),
        );
        let explorer = Self::new_explorer(theme.clone(), &services, cx);
        // #47：编辑与元数据视图共用同一个加载器，编辑后的新快照回填它的缓存。
        let files = metadata.files.clone();
        let mut view = Self {
            explorer,
            explorer_events: None,
            explorer_revealed: None,
            file_operations: explorer_file_ops::FileOperations::default(),
            editor: EditorService::new(
                files.clone(),
                {
                    let files = files.clone();
                    move |resource| files.image_document(resource)
                },
                // #94: one baseline per open document, configured by the shared settings.
                Arc::new(SyntaxDocuments::new(
                    TreeSitterSyntax::default().with_settings(services.clone()),
                )),
                settings,
                schedule,
                schedule_syntax,
                wake,
            ),
            root: root.clone(),
            basket: basket_host::WindowBasket::new(&root),
            bookmarks,
            views: BTreeMap::new(),
            focus_group: None,
            tab_drop: None,
            trace_switch: std::env::var_os("ROVE_EDITOR_SWITCH_TRACE").is_some(),
            switch_started: None,
            theme,
            strings: appearance::shared_strings(),
            locale,
            shell,
            commands: {
                crate::keys::init(cx);
                crate::keys::keys(cx).commands.clone()
            },
            focus: cx.focus_handle(),
            scans: 0,
            scan_failed: false,
            workspace_events: None,
            started,
            first_frame: false,
            settings: services.clone(),
            theme_service,
            settings_events: None,
            theme_events: None,
            index: IndexStatusController::default(),
            feedback_events: None,
            outline,
            workspace: None,
            readonly_overrides: BTreeMap::new(),
            find_shared: crate::find::host::FindShared::new(find_history),
            quick: Default::default(),
            nav,
            semantic: semantic_host::SemanticState::new(&*services),
            search,
            workbench_session_path: None,
            peek: Default::default(),
            metadata,
            editing: edit_host::Editing::new(files),
            markdown: Default::default(),
            markdown_groups: Default::default(),
            images: Default::default(),
            welcome: welcome_host::Welcome::new(&store_for_welcome),
            settings_view: None,
            settings_focus_requested: false,
            settings_notice_shown: false,
            about: Default::default(),
            updates: Default::default(),
            replacement: replacement_host::ReplacementBatch::default(),
            review: review_host::ReviewHost::new(&root, &*services),
            has_folder,
            large_files,
            follow_tail,
            status: Default::default(),
            structured: Default::default(),
            problem_panel: Default::default(),
            hotexit: Default::default(),
            pending_cursors: None,
            references: Default::default(),
            pins: Default::default(),
            comparison: Default::default(),
            history_panel: Default::default(),
            reference_lenses: Default::default(),
        };
        // #24：快速打开、命令面板与转到行已实现：菜单与命令中心据此显示。
        for (id, _, _) in crate::quick_access::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        // #41：速览窗口的命令。
        for (id, _, _) in crate::peek::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        // #29：Markdown 预览的命令。
        for (id, _, _) in crate::markdown::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        view.shell
            .mark_implemented(crate::image_preview::registry::TOGGLE_ZOOM);
        // #28：欢迎页、打开文件 / 文件夹 / 最近、设置、键位与颜色主题。
        for (id, _, _) in crate::welcome::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        // #22：查看完整的超长行。
        view.shell
            .mark_implemented(crate::large_file::long_line::OPEN_LONG_LINE);
        // #27：状态栏条目的选择器命令（更改缩进 / 编码 / 语言模式、更改行尾序列）。
        for (id, _, _) in crate::status_items::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        view.shell
            .mark_implemented(crate::status_items::registry::CHANGE_EOL);
        // #60：引用视图的命令（层级相关的 6 条只登记，不标记为已实现）。
        view.shell.mark_implemented(crate::navigation_history::VIEW);
        for (id, _, _) in crate::references::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        // #60：转到工作区中的符号（`Ctrl+T`）。
        for (id, _, _) in crate::workspace_symbols::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        for id in crate::outline::structure::commands() {
            view.shell.mark_implemented(id);
        }
        for (id, _, _) in crate::review::registry::COMMANDS {
            view.shell.mark_implemented(*id);
        }
        // 装配校验：每个贡献的工厂、标题与命令都必须存在（#2/#16 的职责）。
        for (id, c) in view.shell.contributions.entries() {
            assert!(
                KNOWN_FACTORIES.contains(&c.factory_key.as_ref()),
                "{id}: missing factory {}",
                c.factory_key
            );
            view.strings
                .text(&c.title)
                .expect("registered contribution title");
            if let Some(command) = &c.command {
                assert!(
                    view.commands.registry().get(command).is_some(),
                    "{id}: unregistered command {command}"
                );
            }
        }
        view.shell
            .set_theme_kind(view.theme_service.current().kind());
        view.watch_settings(cx);
        view.watch_theme(cx);
        view.watch_feedback(cx);
        // #41：`config.editor.stablePeek` 上下文键。
        view.peek_settings_changed(cx);
        // #42：速览预览里的外部符号片段取自元数据视图。
        view.register_metadata_snippets();
        view.register_truncation_action(tail_host::preview_overlay(), cx);
        view.sync_views(cx);
        view.restore_basket(cx);
        view.register_markdown_context_menu(
            Self::show_basket_markdown_menu,
            Self::dismiss_basket_menu,
        );
        use crate::context_basket::registry as basket;
        for id in [
            basket::ADD,
            basket::COPY_MARKDOWN,
            basket::COPY_REFERENCES,
            basket::CLEAR,
            basket::FOCUS,
        ] {
            view.shell.mark_implemented(id);
        }
        if view.has_folder {
            view.scan(root, cx);
        } else {
            // 空窗口：资源管理器保持“尚未打开文件夹。”空状态，侧边栏小节标题用登记过的文案。
            view.shell.title = view.label("welcome.noFolderTitle", &[]);
        }
        view
    }
    /// #104 热加载：设置服务（文件监听线程）发布的变更合并后回到 UI 线程处理。
    fn watch_settings(&mut self, cx: &mut Context<Self>) {
        let (send, receive) = async_channel::unbounded::<SettingsChange>();
        self.settings_events = Some(self.settings.changes().subscribe(Arc::new(move |change| {
            let _ = send.try_send(change);
        })));
        cx.spawn(async move |this, cx| {
            while let Ok(first) = receive.recv().await {
                let mut keys: BTreeSet<Arc<str>> = first.keys.iter().cloned().collect();
                while let Ok(more) = receive.try_recv() {
                    keys.extend(more.keys.iter().cloned());
                }
                if this
                    .update(cx, |view, cx| view.settings_changed(&keys, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    fn settings_changed(&mut self, keys: &BTreeSet<Arc<str>>, cx: &mut Context<Self>) {
        // 工作台按键现读设置，只需放弃被外部改动的本窗口临时值。
        self.shell.settings_changed(keys);
        if keys.contains(super::locale::KEY) {
            let locale = super::locale::select(&*self.settings, cx);
            if locale != self.locale {
                self.locale = locale;
                self.strings = appearance::shared_strings();
                self.status.invalidate();
                let _ = shell::view::report(
                    self,
                    "locale.restart",
                    Reason::Global(crate::feedback::Severity::Info),
                    Message::key("locale.restart"),
                    Arc::from([]),
                    cx,
                );
                cx.notify();
            }
        }
        if keys.contains(rove_update::mode::SETTING_KEY) {
            self.update_mode_changed(cx);
        }
        if keys.contains(rove_ai::SETTING_ENABLED) {
            self.review_ai_enabled_setting_changed(cx);
        }
        // `workbench.editor.*` 与 `workbench.editorAssociations`（#29）。
        if keys.iter().any(|k| k.starts_with("workbench.editor")) {
            match EditorSettings::read(&*self.settings) {
                Ok(settings) => self.editor.settings = settings,
                Err(e) => {
                    eprintln!("settings: invalid editor settings, keeping previous values: {e}")
                }
            }
        }
        // #29：markdown.* 变化重新渲染；编辑器设置重建后恢复“预览是否可用”。
        self.markdown_settings_changed(keys);
        self.review_settings_changed(keys, cx);
        self.outline_settings_changed(keys, cx);
        self.sync_structured_outline_style();
        if keys.contains("problems.visibility") || keys.contains("problems.decorations.enabled") {
            self.refresh_problem_decorations(cx);
        }
        if keys.contains("json.maxItemsComputed") {
            self.structured_limit_changed(cx);
        }
        // #40：editor.gotoLocation.* / editor.hover.* / editor.occurrencesHighlight* 变化。
        self.nav_settings_changed(keys, cx);
        // #59：editor.semanticHighlighting.enabled / semanticTokenColorCustomizations 变化。
        self.semantic_settings_changed(keys, cx);
        // #25：search.* 变化。
        self.search_settings_changed(keys, cx);
        // #42：rove.metadataView.showDocs 变化：打开着的元数据视图立即重新渲染。
        self.metadata_settings_changed(keys, cx);
        // #23：explorer.* 与装饰设置变化。
        self.explorer_settings_changed(keys, cx);
        // #50：files.hotExit / files.restoreUndoStack 变化（改成 off 时立刻清掉本组备份）。
        if keys.iter().any(|k| {
            &**k == rove_buffer::hotexit::HOT_EXIT
                || &**k == rove_buffer::hotexit::RESTORE_UNDO_STACK
        }) {
            self.hot_exit_settings_changed();
        }
        // 代码视图重读 editor.* 选项（字号、行高、字体……），再乘窗口缩放。
        let zoom = self.shell.zoom() as f64;
        for code in self.code_views() {
            code.update(cx, |code, cx| apply_zoom(code, zoom, cx));
        }
        // #21：editor.find.* 变化。
        if keys
            .iter()
            .any(|k| k.starts_with("editor.find.") || &**k == "editor.wordSeparators")
        {
            for find in self.find_hosts() {
                find.update(cx, |find, cx| find.reload_settings(cx));
            }
        }
        // #41：editor.stablePeek / editor.peekWidgetDefaultFocus 变化。
        if keys
            .iter()
            .any(|k| &**k == "editor.stablePeek" || &**k == "editor.peekWidgetDefaultFocus")
        {
            self.peek_settings_changed(cx);
        }
        // #36：rove.index.enabled / cacheDir 变化：关闭旧的生命周期，按新设置重新打开。
        if self.index.lifecycle().is_some()
            && keys.iter().any(|k| LifecycleConfig::is_lifecycle_key(k))
        {
            self.start_index(cx);
        }
        // 排除与只读规则变化：按新规则重新扫描工作区。
        let mut workspace_keys = rove_config::SettingRegistry::default();
        if rove_workspace::register_settings(&mut workspace_keys).is_ok()
            && keys.iter().any(|k| workspace_keys.get(k).is_some())
        {
            self.scan(self.root.clone(), cx);
        }
        cx.notify();
    }
    /// 主题服务换了主题（`workbench.colorTheme` 等变化后在后台重新加载）：刷新明暗与代码视图配色。
    fn watch_theme(&mut self, cx: &mut Context<Self>) {
        let (send, receive) = async_channel::unbounded::<Version>();
        self.theme_events = Some(self.theme.changes().subscribe(Arc::new(move |v| {
            let _ = send.try_send(v);
        })));
        cx.spawn(async move |this, cx| {
            while receive.recv().await.is_ok() {
                while receive.try_recv().is_ok() {}
                if this.update(cx, |view, cx| view.theme_changed(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        let kind = self.theme_service.current().kind();
        self.shell.set_theme_kind(kind);
        theme_host::apply_icons(self, cx);
        // The code view recolours tokens (colour and fontStyle) itself; stale styles stay on
        // screen until the new ones are ready.
        for code in self.code_views() {
            let theme = self.theme.clone();
            code.update(cx, |code, cx| code.set_theme(theme, kind, cx));
        }
        for find in self.find_hosts() {
            let theme = self.theme.clone();
            find.update(cx, |find, cx| find.set_theme(&theme, kind, cx));
        }
        // #40：悬停卡片、链接与语义同名高亮的颜色。
        self.nav_theme_changed(cx);
        // #59：语义着色的颜色立即更新（不重新查询）。
        self.semantic_theme_changed(cx);
        self.search_theme_changed(cx);
        // #41：速览窗口的配色。
        self.peek_theme_changed(cx);
        // #29：Markdown 预览只推主题变量，不重建实例。
        self.markdown_theme_changed();
        self.review_theme_changed(cx);
        cx.notify();
    }
    fn find_hosts(&self) -> Vec<Entity<crate::find::host::FindHost>> {
        self.views
            .values()
            .flat_map(|views| std::iter::once(&views.primary).chain(&views.secondary))
            .map(|slot| slot.find.clone())
            .collect()
    }
    fn code_views(&self) -> Vec<Entity<CodeView>> {
        self.views
            .values()
            .flat_map(|views| std::iter::once(&views.primary).chain(&views.secondary))
            .map(|slot| slot.code.clone())
            .collect()
    }
    fn label(&self, key: &str, args: &[(&str, String)]) -> String {
        appearance::message(self.strings.as_ref(), key, args)
    }
    /// 主题没有给这个键设色时（各主题覆盖的键不同，例如 Dark+ 没有 `editorGroupHeader.tabsBorder`）
    /// 先用工作台登记的默认值，再不行就透明，与 VS Code 一致；热切换主题后也不会因缺色崩溃。
    fn ui_color(&self, key: &str) -> Hsla {
        self.shell
            .color(self.theme.as_ref(), key)
            .unwrap_or_else(gpui::transparent_black)
    }
    fn scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.scans += 1;
        let generation = self.scans;
        // 流式扫描（#15 `Folder::start`）：根目录已列出就立即返回，资源管理器马上显示；
        // 其余目录随后通过文件事件到达。依赖完整文件列表的功能（快速打开、C# 快速索引、
        // 关闭已删除文件的标签）在扫描完成后再装配。
        let settings = self.settings.clone();
        let task = cx.background_executor().spawn(async move {
            let config = rove_workspace::WorkspaceConfig::from_settings(&*settings)?;
            rove_workspace::Folder::start(root, config)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.scans != generation {
                    return;
                }
                match result {
                    Ok(folder) => view.workspace_started(folder, generation, cx),
                    Err(e) => {
                        eprintln!("workspace: {e}");
                        view.scan_failed = true;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    /// 根目录已可用：资源管理器立即显示；后台等扫描完成后再装配其余消费者。
    fn workspace_started(
        &mut self,
        folder: Arc<rove_workspace::Folder>,
        generation: u32,
        cx: &mut Context<Self>,
    ) {
        let workspace: Arc<dyn Workspace> = folder.clone();
        self.scan_failed = false;
        self.workspace = Some(workspace.clone());
        self.nav.unity_guids = None;
        self.nav.unity_cancel.cancel();
        self.explorer.update(cx, |explorer, _| {
            explorer.set_operations_folder(
                folder.clone(),
                self.root.clone(),
                self.editing.saves.clone(),
            );
        });
        self.show_workspace(&workspace, cx);
        let wait =
            cx.background_executor().spawn({
                let folder = folder.clone();
                async move {
                    rove_workspace::wait_until_complete(&folder, Duration::from_secs(24 * 3600))
                }
            });
        cx.spawn(async move |this, cx| {
            let complete = wait.await;
            let _ = this.update(cx, |view, cx| {
                if view.scans == generation && complete {
                    view.workspace_scanned(workspace, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
    /// 初始扫描完成。
    fn workspace_scanned(&mut self, workspace: Arc<dyn Workspace>, cx: &mut Context<Self>) {
        self.watch_workspace(&workspace, cx);
        // #24：后台建快速打开的文件索引。
        self.quick_workspace_ready(cx);
        // #40：后台建 C# 的 L1 快速声明索引（导航的近似回退）。
        self.nav_workspace_ready(cx);
        cx.notify();
    }
    /// `workbench.editor.closeOnFileDelete`: close tabs whose file was removed or renamed away.
    /// 总是订阅，事件到达时再看设置：`closeOnFileDelete` 可以热加载（#104）。
    fn watch_workspace(&mut self, workspace: &Arc<dyn Workspace>, cx: &mut Context<Self>) {
        let (send, receive) = async_channel::unbounded();
        self.workspace_events = Some(workspace.changes().subscribe(Arc::new(move |batch| {
            let _ = send.try_send(batch);
        })));
        cx.spawn(async move |this, cx| {
            while let Ok(first) = receive.recv().await {
                let mut changes = Vec::new();
                // #24：快速打开的文件列表按事件增量更新。
                let mut quick = Vec::new();
                // #40：L1 快速声明索引的增量更新。
                let mut nav = Vec::new();
                for batch in
                    std::iter::once(first).chain(std::iter::from_fn(|| receive.try_recv().ok()))
                {
                    quick.push((batch.revision.0, batch.events.clone()));
                    nav.extend(batch.events.iter().cloned());
                    changes.extend(batch.events.iter().map(index_change));
                }
                if this
                    .update(cx, |view, cx| {
                        // #36：源文件变化标记过期，项目配置变化触发重建。
                        view.index_files_changed(&changes);
                        if !nav.is_empty() {
                            view.pins.mark_stale();
                            cx.notify();
                        }
                        view.quick_files_changed(quick, cx);
                        view.note_compare_changes(&nav, cx);
                        view.nav_files_changed(&nav, cx);
                        view.apply_explorer_workspace_events(nav, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    /// The installed, window-owned service. Subscribe to events before opening.
    pub fn open_documents(&mut self) -> &mut dyn OpenDocuments {
        &mut self.editor
    }

    /// Installs a placeholder for a registered editor type until its view factory is available.
    pub fn register_editor_placeholder(
        &mut self,
        id: &str,
        label_key: &'static str,
    ) -> CoreResult<()> {
        self.strings.text(&Message::key(label_key))?;
        self.editor
            .settings
            .editors
            .register_placeholder(id, label_key)
    }

    fn note_switch(&mut self, previous: Option<TabId>, start: Instant) {
        if self.trace_switch {
            self.switch_started = self
                .editor
                .active()
                .current()
                .filter(|tab| previous != Some(tab.id) && tab.opened().is_some())
                .map(|tab| (tab.id, start));
        }
    }

    fn switch_tab(&mut self, group: EditorGroupId, tab: TabId) {
        let start = Instant::now();
        let previous = self.editor.active().active;
        self.editor.activate(group, tab, true);
        self.note_switch(previous, start);
    }

    /// Shared by the command palette and shortcut dispatch.
    pub fn command_registry(&self) -> &CommandRegistry {
        self.commands.registry()
    }

    /// 编辑器组与标签命令由 #17 的服务直接执行；其余命令交给 #14 的命令表（`CommandCenter`），
    /// 已登记未实现的命令把标题作为状态栏临时消息显示（3 秒后消失）。
    fn command(&mut self, id: &str, cx: &mut Context<Self>) {
        self.run_invocation(
            Invocation {
                id: id.into(),
                args: Value::Null,
            },
            cx,
        )
    }

    fn run_invocation(&mut self, invocation: Invocation, cx: &mut Context<Self>) {
        let id = invocation.id.clone();
        let id = id.as_ref();
        let start = Instant::now();
        let previous = self.editor.active().active;
        if crate::index_status::is_index_command(id) {
            self.index_command(id, cx);
            return;
        }
        if self.structured_command(id, cx) || self.follow_command(&invocation, cx) {
            return;
        }
        // #47：带参数的编辑命令，以及关闭有未保存修改的标签（先确认）。
        if id == code_view::smart_selection::SELECT_TO_BRACKET {
            let include = code_view::smart_selection::includes_brackets(&invocation.args);
            self.code_view()
                .update(cx, |code, cx| code.select_to_bracket(include, cx));
            return;
        }
        if code_view::commands::TYPE_COMMANDS.contains(&id) {
            self.type_command(&invocation.args, cx);
            return;
        }
        // #27：状态栏条目的选择器命令；`changeEOL` 带参数时直接统一行尾（#49），不带参数时弹选择器。
        if crate::status_items::registry::is_status_command(id) {
            self.status_command(id, &invocation.args, cx);
            return;
        }
        if self.bookmark_command(id, cx) || self.basket_command(id, cx) {
            return;
        }
        if id == crate::image_preview::registry::TOGGLE_ZOOM {
            self.toggle_image_fit(cx);
            return;
        }
        if id == "workbench.action.closeActiveEditor" && self.close_active_checked(cx) {
            return;
        }
        // #29：Markdown 预览命令。
        if Self::is_markdown_command(id) {
            self.markdown_command(id, cx);
            return;
        }
        // #22：查看完整的超长行。
        if self.large_file_command(id, cx) {
            return;
        }
        if self.commands.is_registered(id) && editor_actions::execute(&mut self.editor, id) {
            self.note_switch(previous, start);
            cx.notify();
            return;
        }
        // Registered but not implemented yet: the status bar shows the command title (the
        // placeholder titles say "尚未实现") instead of pretending it ran.
        let title = self
            .commands
            .registry()
            .get(id)
            .map(|c| c.title_key.clone());
        let executor: Arc<dyn CommandExecutor> = self.commands.clone();
        let task = executor.execute(invocation, Cancellation::default());
        let task = cx.background_executor().spawn(task);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let key = match (result, title) {
                (Ok(Value::String(key)), _) => Some(key),
                (Err(Error::Unsupported), title) => title,
                _ => None,
            };
            let _ = this.update(cx, |view, cx| {
                if let Some(key) = key {
                    let _ = shell::view::report(
                        view,
                        "command.placeholder",
                        Reason::Receipt,
                        Message::key(key),
                        Arc::from([]),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Chord feedback from the keybinding service: "waiting for the next key" / "not a command".
    fn chord_status(&mut self, status: &crate::keys::ChordStatus, cx: &mut Context<Self>) {
        use crate::keys::ChordStatus;
        let (key, keys) = match status {
            ChordStatus::Pending(keys) => ("keybindings.chordPending", keys),
            ChordStatus::Aborted(keys) => ("keybindings.chordAborted", keys),
            ChordStatus::Cleared => {
                let _ = crate::feedback::FeedbackService::dismiss(
                    &mut self.shell.feedback,
                    "keybindings.chord",
                );
                cx.notify();
                return;
            }
        };
        let message = Message {
            key: key.into(),
            args: Arc::from([("keys".into(), keys.as_ref().into())]),
        };
        let _ = shell::view::report(
            self,
            "keybindings.chord",
            Reason::Receipt,
            message,
            Arc::from([]),
            cx,
        );
    }

    // ------------------------------------------------------------- code views per group

    fn new_slot(&self, group: EditorGroupId, secondary: bool, cx: &mut Context<Self>) -> CodeSlot {
        let theme = self.theme.clone();
        let theme_kind = self.theme_service.current().kind();
        let settings = self.settings.clone();
        let zoom = self.shell.zoom() as f64;
        let code = cx.new(|cx| {
            let mut code = CodeView::new(
                CodeViewServices {
                    settings,
                    theme,
                    theme_kind,
                },
                cx,
            );
            if zoom != 1.0 {
                apply_zoom(&mut code, zoom, cx);
            }
            code
        });
        let events = cx.subscribe(&code, move |this, _, event: &CodeViewEvent, cx| {
            this.code_event(group, secondary, event, cx);
            // 面包屑与大纲“跟随光标”随光标更新（#26）。
            if matches!(event, CodeViewEvent::SelectionChanged { .. }) {
                cx.notify();
            }
        });
        let find = {
            let (code, shared) = (code.clone(), self.find_shared.clone());
            let (settings, strings) = (self.settings.clone(), self.strings.clone());
            let theme = self.theme.clone();
            cx.new(|cx| {
                crate::find::host::FindHost::new(
                    code, shared, settings, strings, &theme, theme_kind, cx,
                )
            })
        };
        CodeSlot {
            code,
            find,
            shown: None,
            edit_doc: None,
            structured_mark: None,
            _events: events,
        }
    }

    /// Writes the shown tab's live scroll and selection back to its `ViewState`.
    fn code_event(
        &mut self,
        group: EditorGroupId,
        secondary: bool,
        event: &CodeViewEvent,
        cx: &mut Context<Self>,
    ) {
        // #40：悬停、Ctrl+悬停 / 点击、语义同名高亮跟随指针、光标与文本。
        self.nav_code_event(group, secondary, event, cx);
        // #29：编辑器滚动 / 选区 → Markdown 预览。
        self.markdown_code_event(group, secondary, event);
        self.review_code_event(group, secondary, event);
        match event {
            CodeViewEvent::UserScrolled {
                old_top,
                new_top,
                at_end,
            } => {
                return self.follow_user_scroll(group, secondary, *old_top, *new_top, *at_end, cx);
            }
            CodeViewEvent::EditBlocked { position, reasons } => {
                return self.edit_blocked(group, secondary, *position, reasons, cx);
            }
            CodeViewEvent::ToggleReadonlyRequested => {
                return self.toggle_readonly_in_session(group, secondary, cx);
            }
            // #47：编辑后同步文档、其他视图、语法、BufferStates 与脏标记。
            CodeViewEvent::Edited(notice) => {
                return self.text_edited(group, secondary, notice, cx);
            }
            CodeViewEvent::OverlayClicked { line, command, .. } => {
                return self.truncation_overlay_clicked(
                    group,
                    secondary,
                    *line,
                    command.as_ref(),
                    cx,
                );
            }
            _ => {}
        }
        let Some(slot) = self.views.get(&group).and_then(|views| {
            if secondary {
                views.secondary.as_ref()
            } else {
                Some(&views.primary)
            }
        }) else {
            return;
        };
        let Some(shown) = slot.shown else { return };
        if let CodeViewEvent::SelectionChanged { selection, .. } = event {
            let code = slot.code.read(cx);
            if code.version() != shown.version || code.selection() != *selection {
                return;
            }
        }
        let Some(pane) = self.editor.groups.get_mut(&group) else {
            return;
        };
        if let CodeViewEvent::ViewportChanged(viewport) = event {
            if !secondary {
                pane.rows = (viewport.last_line.saturating_sub(viewport.first_line) + 1) as f64;
            }
        }
        let Some(tab) = pane.tab_mut(shown.tab) else {
            return;
        };
        let state = if secondary {
            match tab.secondary.as_mut() {
                Some(state) => state,
                None => return,
            }
        } else {
            &mut tab.view
        };
        match event {
            CodeViewEvent::SelectionChanged { selection, .. } => {
                let moved = state.cursor != selection.active;
                state.cursor = selection.active;
                state.selection = if selection.is_empty() {
                    None
                } else {
                    TextRange::new(selection.start(), selection.end()).ok()
                };
                if moved && self.remember_hot_exit_cursor(group, shown, secondary) {
                    self.note_hot_exit_edit(shown.document, cx);
                }
            }
            CodeViewEvent::ViewportChanged(viewport) => {
                state.scroll = viewport.top;
                state.scroll_x = viewport.scroll_x;
            }
            CodeViewEvent::FoldsChanged(folds) => state.folds = folds.clone(),
            CodeViewEvent::TextChanged
            | CodeViewEvent::UserScrolled { .. }
            | CodeViewEvent::EditBlocked { .. }
            | CodeViewEvent::ToggleReadonlyRequested
            | CodeViewEvent::PointerMoved { .. }
            | CodeViewEvent::PointerLeft
            | CodeViewEvent::LinkClicked { .. }
            | CodeViewEvent::LinkMenuRequested { .. }
            | CodeViewEvent::Edited(_) => {}
            // #22：截断标记的点击由 `large_file_host` 处理（不是视图状态）。
            CodeViewEvent::OverlayClicked { .. } => {}
        }
    }

    /// The document a code view shows, if any.
    fn shown_document(&self, group: EditorGroupId, secondary: bool) -> Option<Arc<Document>> {
        let views = self.views.get(&group)?;
        let slot = if secondary {
            views.secondary.as_ref()?
        } else {
            &views.primary
        };
        let shown = slot.shown?;
        self.editor
            .groups
            .get(&group)?
            .tab(shown.tab)
            .and_then(Tab::opened)
            .map(|opened| opened.document.clone())
    }

    /// Read-only reasons shown for a document (UX_SPEC §3.4): huge file, metadata view, disk
    /// attribute and read-only rules, adjusted by "toggle read-only in this session".
    fn read_only_of(&self, document: &Document) -> Arc<[ReadOnlyReason]> {
        read_only_for(&self.readonly_overrides, document)
    }

    /// `workbench.action.files.toggleActiveEditorReadonlyInSession`: per document, never for
    /// huge files (they are read-only by construction).
    fn toggle_readonly_in_session(
        &mut self,
        group: EditorGroupId,
        secondary: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.shown_document(group, secondary) else {
            return;
        };
        if document
            .metadata
            .read_only
            .iter()
            .any(|r| matches!(r, ReadOnlyReason::HugeFile | ReadOnlyReason::Metadata))
        {
            return;
        }
        let now = !self.read_only_of(&document).is_empty();
        self.readonly_overrides.insert(document.id, !now);
        self.refresh_read_only(cx);
    }

    /// Push each shown document's read-only state into its code views.
    fn refresh_read_only(&mut self, cx: &mut Context<Self>) {
        let slots: Vec<(EditorGroupId, bool)> = self
            .views
            .iter()
            .flat_map(|(g, v)| {
                std::iter::once((*g, false)).chain(v.secondary.as_ref().map(|_| (*g, true)))
            })
            .collect();
        for (group, secondary) in slots {
            let reasons = self
                .shown_document(group, secondary)
                .map(|d| self.read_only_of(&d))
                .unwrap_or_else(|| Arc::from([]));
            if let Some(code) = self.group_code(group, secondary).cloned() {
                code.update(cx, |code, cx| code.set_read_only(reasons, cx));
            }
        }
        // #47：会话的只读原因跟着变（编辑命令据此拒绝）。
        self.refresh_edit_read_only();
        cx.notify();
    }

    /// Typing into a read-only editor: a cursor hint with the reason (UX_SPEC §6.1 level 2).
    fn edit_blocked(
        &mut self,
        group: EditorGroupId,
        secondary: bool,
        position: rove_base::Position,
        reasons: &[ReadOnlyReason],
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.shown_document(group, secondary) else {
            return;
        };
        let reason = if self.formatted_tab_title(&document.resource).is_some() {
            self.label(crate::follow_tail::READONLY_REASON, &[])
        } else {
            reasons
                .first()
                .map(|r| self.label(code_view::read_only_reason_key(r), &[]))
                .unwrap_or_default()
        };
        // 超大文件与元数据视图（#42）的只读不能在会话中取消，提示里不提切换。
        let key = if reasons
            .iter()
            .any(|r| matches!(r, ReadOnlyReason::HugeFile | ReadOnlyReason::Metadata))
        {
            "codeView.readonly.cannotEdit"
        } else {
            "codeView.readonly.cannotEditToggle"
        };
        let message = Message {
            key: key.into(),
            args: Arc::from([("reason".into(), reason.into())]),
        };
        let _ = shell::view::report(
            self,
            "codeView.readonly",
            Reason::NoResult {
                document: document.id,
                position,
            },
            message,
            Arc::from([]),
            cx,
        );
    }

    /// Loads each group's active tab into that group's code view. The outgoing tab's state is
    /// already in its `ViewState` (see [`Self::code_event`]); the incoming tab's state is restored
    /// from its own, and a pending reveal from a completed open is applied last.
    fn sync_views(&mut self, cx: &mut Context<Self>) {
        let mut revealed = false;
        let groups: Vec<_> = self.editor.groups.keys().copied().collect();
        self.views.retain(|group, _| groups.contains(group));
        for group in groups {
            if !self.views.contains_key(&group) {
                let primary = self.new_slot(group, false, cx);
                self.views.insert(
                    group,
                    GroupViews {
                        primary,
                        secondary: None,
                    },
                );
            }
            let side_by_side = self.editor.groups[&group]
                .current()
                .is_some_and(|tab| tab.secondary.is_some());
            match (side_by_side, self.views[&group].secondary.is_some()) {
                (true, false) => {
                    let slot = self.new_slot(group, true, cx);
                    self.views.get_mut(&group).unwrap().secondary = Some(slot);
                }
                (false, true) => self.views.get_mut(&group).unwrap().secondary = None,
                _ => {}
            }
            revealed |= self.sync_slot(group, false, cx);
            if side_by_side {
                revealed |= self.sync_slot(group, true, cx);
            }
        }
        // #52：打开并定位之后才写 `addCursorsAtSearchResults` 的多光标（见 `search_host.rs`）。
        if revealed {
            self.apply_pending_cursors(cx);
        }
        // #59：换了文档 / 换了版本 / 索引换代都要重新判定语义着色（关闭时不发查询）。
        self.refresh_semantic(cx);
        self.sync_reference_lenses(cx);
    }

    /// 把活动标签载入代码视图；返回是否应用了“打开时的定位”（#52 的多光标跟在它后面）。
    fn sync_slot(&mut self, group: EditorGroupId, secondary: bool, cx: &mut Context<Self>) -> bool {
        let Self {
            editor,
            views,
            readonly_overrides,
            root,
            ..
        } = self;
        let selection_syntax = editor.selection_syntax();
        let pane = editor.groups.get_mut(&group).unwrap();
        let views = views.get_mut(&group).unwrap();
        let slot = if secondary {
            views.secondary.as_mut().unwrap()
        } else {
            &mut views.primary
        };
        let tab = pane
            .current_mut()
            .filter(|tab| tab.kind == EditorKind::Text && tab.opened().is_some());
        let target = tab.as_ref().map(|tab| {
            let opened = tab.opened().unwrap();
            Shown {
                tab: tab.id,
                document: opened.document.id,
                version: opened.document.text.version(),
            }
        });
        let reveal = tab
            .as_ref()
            .filter(|_| !secondary)
            .and_then(|tab| tab.reveal);
        let resource = tab
            .as_ref()
            .map(|tab| &tab.opened().unwrap().document.resource);
        if !slot.code.read(cx).blame_path_matches(root, resource) {
            let path = match resource {
                Some(Resource::Workspace(path)) => Some(root.join(path.as_str())),
                Some(Resource::File(path)) => Some(path.clone()),
                _ => None,
            };
            slot.code.update(cx, |code, cx| {
                code.set_blame_path(path);
                cx.notify();
            });
        }
        if !slot.code.read(cx).git_diff_path_matches(root, resource) {
            let git_path = match resource {
                Some(Resource::Workspace(relative)) => Some((root.clone(), relative.clone())),
                _ => None,
            };
            slot.code
                .update(cx, |code, cx| code.set_git_diff_path(git_path, cx));
        }
        if slot.shown == target && reveal.is_none() {
            return false;
        }
        let previous = std::mem::replace(&mut slot.shown, target);
        let Some(tab) = tab else {
            slot.code
                .update(cx, |code, cx| code.set_text(None, false, cx));
            return false;
        };
        let opened = tab.opened().unwrap();
        let text = opened.document.text.clone();
        let language = opened.document.metadata.language.clone();
        let syntax = opened.syntax.clone();
        let level = opened.document.metadata.size;
        let document = opened.document.clone();
        let state = if secondary {
            tab.secondary.clone().unwrap_or_default()
        } else {
            tab.view.clone()
        };
        let search_range = tab.search_range();
        if !secondary {
            tab.reveal = None;
        }
        // A new snapshot of the document already shown keeps the live view state.
        let same = matches!((previous, target), (Some(p), Some(t)) if p.tab == t.tab && p.document == t.document);
        let changed = previous != target;
        let code = slot.code.clone();
        let read_only = read_only_for(readonly_overrides, &document);
        code.update(cx, |code, cx| {
            if changed {
                code.set_document_level(level, cx);
                code.set_text(Some(text), same, cx);
                code.set_language(Some(language), cx);
                code.set_syntax(syntax, None, cx);
                code.set_selection_syntax(document.id, selection_syntax);
                code.set_read_only(read_only, cx);
                if !same {
                    // Folds first: the saved scroll position is in screen lines.
                    code.set_folds(&state.folds, cx);
                    code.set_scroll_position(
                        ScrollPosition {
                            top: state.scroll,
                            x: state.scroll_x,
                        },
                        false,
                        cx,
                    );
                    if reveal.is_none() {
                        code.set_selection(selection_of(&state), None, cx);
                    }
                }
            }
            if changed || reveal.is_some() {
                use crate::code_view::minimap::{Marker, MarkerKind};
                let markers = search_range
                    .into_iter()
                    .map(|range| Marker {
                        lines: range.start().line.0..range.end().line.0.saturating_add(1),
                        kind: MarkerKind::Range,
                    })
                    .collect();
                code.set_minimap_markers("searchResult", markers, cx);
            }
            if reveal.is_some() {
                code.set_selection(selection_of(&state), Some(Reveal::CenterIfOutside), cx);
            }
        });
        if let Some(shown) = target.filter(|_| reveal == Some(TabReveal::OpenLocation)) {
            if self.remember_hot_exit_cursor(group, shown, false) {
                self.note_hot_exit_edit(shown.document, cx);
            }
        }
        reveal.is_some()
    }

    /// A background analysis of `document` finished: hand the new snapshot to the code views
    /// showing it. `changed` is the analysis' changed-line set (new snapshot coordinates);
    /// only those lines are restyled, the rest keep their cached styles (#20).
    fn refresh_syntax(
        &mut self,
        document: DocumentId,
        changed: Option<Arc<[rove_base::LineRange]>>,
        cx: &mut Context<Self>,
    ) {
        let Self { editor, views, .. } = self;
        for slot in views
            .values()
            .flat_map(|views| std::iter::once(&views.primary).chain(&views.secondary))
        {
            let Some(shown) = slot.shown.filter(|shown| shown.document == document) else {
                continue;
            };
            let Some(opened) = editor
                .groups
                .values()
                .find_map(|pane| pane.tab(shown.tab))
                .and_then(Tab::opened)
                .filter(|opened| opened.document.text.version() == shown.version)
            else {
                continue;
            };
            let syntax = opened.syntax.clone();
            let changed = changed.clone();
            slot.code.update(cx, |code, cx| {
                code.set_syntax(syntax, changed.as_deref(), cx)
            });
        }
        cx.notify();
    }

    /// Whether a tab's document is presented read-only (lock icon on the tab).
    fn tab_read_only(&self, tab: &Tab) -> bool {
        crate::editors::settings::is_image_preview(&tab.kind)
            || tab
                .opened()
                .is_some_and(|opened| !self.read_only_of(&opened.document).is_empty())
    }

    /// Read-only reasons the focused code view shows (tests, status entries).
    pub fn active_read_only(&self, cx: &App) -> Vec<ReadOnlyReason> {
        self.code_view().read(cx).read_only().to_vec()
    }

    /// The focused group's code view (the active editor).
    pub fn code_view(&self) -> &Entity<CodeView> {
        &self.views[&self.editor.focused].primary.code
    }

    /// The find widget paired with the focused group's primary code view.
    pub fn find_host(&self) -> &Entity<crate::find::host::FindHost> {
        &self.views[&self.editor.focused].primary.find
    }

    /// The code view of a group, if the group exists.
    fn group_code(&self, group: EditorGroupId, secondary: bool) -> Option<&Entity<CodeView>> {
        let views = self.views.get(&group)?;
        if secondary {
            views.secondary.as_ref().map(|slot| &slot.code)
        } else {
            Some(&views.primary.code)
        }
    }

    /// Moves keyboard focus into a group's code view (tab clicks, group focus changes).
    fn focus_group_code(&self, group: EditorGroupId, window: &mut Window, cx: &App) {
        match self.group_code(group, false) {
            Some(code) => window.focus(&code.focus_handle(cx)),
            None => window.focus(&self.focus),
        }
    }

    /// 状态栏左侧的临时消息（#16 的反馈层；测试用）。没有消息时是空串。
    #[cfg(test)]
    fn status(&self) -> String {
        shell::view::status_message_text(self).unwrap_or_default()
    }
    fn render_file_tree(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        if self.scan_failed {
            return div()
                .px_2()
                .child(self.label("workbench.scanFailed", &[]))
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .debug_selector(|| "explorer-tree".into())
            .child(self.explorer.clone())
            .into_any_element()
    }
}

// ------------------------------------------------------------- #36 C# 索引状态

/// #15 的文件事件 → 索引生命周期的变化（项目相对路径）。
fn index_change(event: &FileEvent) -> SourceChange {
    match event {
        FileEvent::Created(p) => SourceChange::Created(p.as_str().to_owned()),
        FileEvent::Changed(p) => SourceChange::Changed(p.as_str().to_owned()),
        FileEvent::Removed(p) => SourceChange::Removed(p.as_str().to_owned()),
        FileEvent::Renamed { from, to } => SourceChange::Renamed {
            from: from.as_str().to_owned(),
            to: to.as_str().to_owned(),
        },
        FileEvent::RescanRequired => SourceChange::Rescan,
    }
}

impl Workbench {
    /// 按设置（#104 的统一设置服务）启动索引生命周期。`rove.index.enabled = false` 时只显示
    /// “已禁用”，不创建缓存目录、不启动索引进程。替换旧的生命周期时旧的随之关闭。
    fn start_index(&mut self, cx: &mut Context<Self>) {
        let config = LifecycleConfig::from_settings(&*self.settings);
        let lifecycle = IndexLifecycle::start(
            self.root.clone(),
            config,
            Arc::new(ProcessBuilder::default()),
        );
        self.attach_index(lifecycle, cx);
    }

    /// 装上一个生命周期并订阅它的状态（测试用它注入假的索引进程）。
    pub(crate) fn attach_index(&mut self, lifecycle: IndexLifecycle, cx: &mut Context<Self>) {
        let (send, receive) = async_channel::unbounded::<IndexStatus>();
        let subscription = lifecycle.changes().subscribe(Arc::new(move |status| {
            let _ = send.try_send(status);
        }));
        let epoch = self.index.attach(Some(lifecycle), Some(subscription));
        // #40：查询路由的语义来源换成新的生命周期。
        self.nav_index_attached(cx);
        let current = self.index.status().clone();
        self.index_status_changed(epoch, current, cx);
        cx.spawn(async move |this, cx| {
            while let Ok(first) = receive.recv().await {
                let batch: Vec<_> = std::iter::once(first)
                    .chain(std::iter::from_fn(|| receive.try_recv().ok()))
                    .collect();
                let applied = this.update(cx, |view, cx| {
                    for status in batch {
                        view.index_status_changed(epoch, status, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// 状态变化：更新状态栏条目；进入失败时经反馈层报一次通知，恢复后收起。
    fn index_status_changed(&mut self, epoch: u64, status: IndexStatus, cx: &mut Context<Self>) {
        match self.index.apply(epoch, status) {
            Reaction::Notify(failure) => {
                let (key, reason, message, actions) =
                    index_status::failure_notification(&failure, self.strings.as_ref());
                let _ = shell::view::report(self, &key, reason, message, actions, cx);
            }
            Reaction::Recovered => {
                for key in index_status::failure_keys() {
                    let _ =
                        crate::feedback::FeedbackService::dismiss(&mut self.shell.feedback, &key);
                }
            }
            Reaction::None => {}
        }
        let entry = index_status::status_entry(
            self.index.status(),
            self.strings.as_ref(),
            rove_lang_cs::lifecycle::meta::now_ms(),
        );
        let shell = &mut self.shell;
        match entry {
            Some(entry) => {
                let _ =
                    shell
                        .status_bar
                        .set(&shell.contributions, index_status::STATUS_ITEM, entry);
            }
            None => {
                shell.status_bar.remove(index_status::STATUS_ITEM);
            }
        }
        // #40：索引就绪 / 重建完成时静默刷新语义同名高亮。
        self.nav_index_changed(cx);
        cx.notify();
    }

    fn missing_project_files(&self) -> bool {
        matches!(
            self.index.status().state,
            rove_lang_cs::lifecycle::IndexState::MissingProjectFiles
        )
    }

    fn semantic_hint_key(&self, normal: &'static str) -> &'static str {
        if self.missing_project_files() {
            "index.hint.missingProjects"
        } else {
            normal
        }
    }

    fn semantic_hint(&self, message: rove_i18n::Message) -> rove_i18n::Message {
        if message.key.ends_with(".approximate") && self.missing_project_files() {
            rove_i18n::Message::key("index.hint.missingProjects")
        } else {
            message
        }
    }

    fn index_files_changed(&self, changes: &[SourceChange]) {
        if let Some(lifecycle) = self.index.lifecycle() {
            if !changes.is_empty() {
                lifecycle.files_changed(changes);
            }
        }
    }

    /// 通知按钮（“查看详情”“重试”）发出的动作就是命令 ID。
    fn watch_feedback(&mut self, cx: &mut Context<Self>) {
        use crate::feedback::{FeedbackEvent, FeedbackService};
        let (send, receive) = async_channel::unbounded::<FeedbackEvent>();
        self.feedback_events = Some(self.shell.feedback.events().subscribe(Arc::new(
            move |event| {
                let _ = send.try_send(event);
            },
        )));
        cx.spawn(async move |this, cx| {
            while let Ok(event) = receive.recv().await {
                let (key, action) = match event {
                    FeedbackEvent::Action { key, action } => (key, action),
                    FeedbackEvent::Dismissed { key }
                        if key.starts_with(crate::explorer::registry::FILE_OP_FEEDBACK_PREFIX) =>
                    {
                        if this
                            .update(cx, |view, _| view.file_operation_dismissed(&key))
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }

                    // #140：保存失败的通知 / 模态框被关掉，那次保存就此作罢，忘掉记住的请求。
                    FeedbackEvent::Dismissed { key } if key.starts_with("save.") => {
                        if this
                            .update(cx, |view, _| view.save_feedback_dismissed(&key))
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    _ => continue,
                };
                if key.starts_with(crate::explorer::registry::FILE_OP_FEEDBACK_PREFIX) {
                    if this
                        .update(cx, |view, cx| view.file_operation_choice(&key, &action, cx))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                // #47：#49 的通知、模态框与提示条按钮。
                if key.starts_with("save.") {
                    if this
                        .update(cx, |view, cx| view.save_feedback_action(&key, &action, cx))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                // #149：更新提示条 / 通知上的「重启」「下载」「稍后」。
                if key.starts_with("update.") {
                    if this
                        .update(cx, |view, cx| {
                            view.update_feedback_action(&key, &action, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                if key.as_ref() == basket_host::CLOSE_SAVE_FAILURE {
                    if action.as_ref() == basket_host::DISCARD_ON_CLOSE
                        && this
                            .update(cx, |view, cx| view.discard_basket_and_close_window(cx))
                            .is_err()
                    {
                        break;
                    }
                    continue;
                }
                if !key.starts_with(index_status::FAILURE_KEY_PREFIX)
                    || !index_status::is_index_command(&action)
                {
                    continue;
                }
                if this
                    .update(cx, |view, cx| view.index_command(&action, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// `rove.index.rebuild` / `showDetails` / `openLog`。
    fn index_command(&mut self, id: &str, cx: &mut Context<Self>) {
        match id {
            index_status::REBUILD => {
                if let Some(lifecycle) = self.index.lifecycle() {
                    lifecycle.rebuild();
                }
            }
            index_status::SHOW_DETAILS => {
                let shell = &mut self.shell;
                shell.layout.panel_visible = true;
                shell.layout.active_panel_view = Some(index_status::DETAILS_VIEW.into());
                shell.schedule_save(cx);
            }
            index_status::OPEN_LOG => {
                let log = self
                    .index
                    .status()
                    .info
                    .log
                    .clone()
                    .filter(|path| path.is_file());
                match log {
                    Some(path) => {
                        if let Err(e) = self.open_documents().open(
                            Resource::File(path),
                            OpenOptions::default(),
                            Cancellation::default(),
                        ) {
                            eprintln!("index log: {e}");
                        }
                    }
                    None => {
                        let _ = shell::view::report(
                            self,
                            "rove.index.noLog",
                            Reason::Receipt,
                            Message::key("index.noLog"),
                            Arc::from([]),
                            cx,
                        );
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn render_index_details(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.index.status();
        let now = rove_lang_cs::lifecycle::meta::now_ms();
        let lines = index_status::details_lines(status, self.strings.as_ref(), now);
        let actions = index_status::details_actions(&status.state);
        let link = self
            .shell
            .color(self.theme.as_ref(), "textLink.foreground")
            .or_else(|| {
                self.shell
                    .color(self.theme.as_ref(), "notificationLink.foreground")
            });
        let zoom = self.shell.zoom();
        let buttons: Vec<_> = actions
            .into_iter()
            .map(|(command, label)| {
                div()
                    .id(SharedString::from(format!("index-details-{command}")))
                    .cursor_pointer()
                    .when_some(link, |d, c| d.text_color(c))
                    .child(self.label(label, &[]))
                    .on_click(cx.listener(move |v, _, _, cx| v.index_command(command, cx)))
            })
            .collect();
        div()
            .id("index-details")
            .px(px(8.0 * zoom))
            .flex()
            .flex_col()
            .gap(px(4.0 * zoom))
            .text_size(px(shell::view::UI_FONT_SIZE * zoom))
            .children(lines.into_iter().map(|line| div().child(line)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.0 * zoom))
                    .children(buttons),
            )
            .into_any_element()
    }
}

/// 骨架装配的工厂：视图容器与状态栏条目由工作台通用绘制，文件夹小节是骨架文件树，问题面板是空状态。
const KNOWN_FACTORIES: [&str; 16] = [
    crate::shell::catalog::OPEN_EDITORS,
    crate::shell::catalog::BOOKMARKS,
    CONTAINER_FACTORY,
    STATUS_FACTORY,
    FILE_VIEW,
    PROBLEMS,
    crate::index_status::DETAILS_VIEW,
    crate::outline::registry::OUTLINE_VIEW,
    search_host::SEARCH_FACTORY,
    // #29：编辑器标题栏的“显示源码 / 显示预览”按钮。
    crate::markdown::registry::TITLE_FACTORY,
    // #60：面板里的「引用」视图。
    crate::references::registry::VIEW,
    crate::navigation_history::VIEW,
    crate::context_basket::registry::SECTION,
    crate::follow_tail::TITLE_FACTORY,
    crate::review::registry::LAYERS_VIEW,
    crate::review::registry::TITLE_FACTORY,
];
impl ShellHost for Workbench {
    fn shell(&self) -> &Shell {
        &self.shell
    }
    fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }
    fn strings(&self) -> &dyn Strings {
        self.strings.as_ref()
    }
    fn theme(&self) -> &dyn Theme {
        self.theme.as_ref()
    }
    fn commands(&self) -> &CommandRegistry {
        self.commands.registry()
    }
    fn render_editor(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("editor")
            .debug_selector(|| "editor".into())
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            // 主题可能不给 editor.* 设色（例如 Light+ 没有 editor.foreground）：用代码视图
            // 解析好的调色板（与 VS Code 一样回落到默认值），热切换主题时也不会缺色。
            .bg(color(self.code_view().read(cx).palette().background))
            .text_color(color(self.code_view().read(cx).palette().foreground))
            .child(self.editor_grid(cx))
            .into_any_element()
    }
    fn render_view(
        &mut self,
        factory_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match factory_key {
            crate::shell::catalog::OPEN_EDITORS => Some(self.render_open_editors(cx)),
            FILE_VIEW => Some(self.render_file_tree(cx)),
            crate::shell::catalog::BOOKMARKS => Some(self.render_bookmarks(cx)),
            crate::context_basket::registry::SECTION => Some(self.render_basket(window, cx)),
            PROBLEMS => Some(self.render_structured_problems(cx)),
            crate::index_status::DETAILS_VIEW => Some(self.render_index_details(cx)),
            crate::outline::registry::OUTLINE_VIEW => Some(self.render_outline(cx)),
            search_host::SEARCH_FACTORY => Some(self.render_search(cx)),
            crate::references::registry::VIEW => Some(self.render_references(cx)),
            crate::navigation_history::VIEW => Some(self.render_history_panel(window, cx)),
            crate::review::registry::LAYERS_VIEW => Some(self.render_review_sidebar(cx)),
            _ => None,
        }
    }

    fn sidebar_title_action(
        &mut self,
        container: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if container == crate::review::registry::CONTAINER {
            Some(self.render_review_sidebar_actions(cx))
        } else {
            None
        }
    }

    fn activity_badge(&self, container: &str) -> usize {
        if container == crate::context_basket::registry::CONTAINER {
            self.basket.contents.items().len()
        } else if container == crate::review::registry::CONTAINER {
            self.review_activity_badge()
        } else {
            0
        }
    }

    fn section_title(&self, id: &str) -> Option<String> {
        (id == FILE_VIEW).then(|| self.shell.title.clone())
    }
    fn active_document(&self) -> Option<DocumentId> {
        self.editor
            .active()
            .current()
            .and_then(Tab::opened)
            .map(|o| o.document.id)
    }
    fn editor_focus(&self) -> FocusHandle {
        self.focus.clone()
    }
    fn run_external_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "workbench.action.quit" {
            cx.defer(session_host::quit);
            return;
        }
        if id == crate::follow_tail::RESUME {
            self.focus_group_code(self.editor.focused, window, cx);
        }
        if self.problem_panel_command(id, window, cx) {
            return;
        }
        #[cfg(windows)]
        if crate::explorer::registry::is_clipboard_command(id) {
            self.explorer_clipboard_command(id, window, cx);
            return;
        }
        if explorer_file_ops::handles(id) {
            self.file_operation(id, cx);
            return;
        }

        if crate::explorer::registry::is_name_command(id) {
            self.explorer
                .update(cx, |explorer, cx| explorer.name_command(id, window, cx));
            return;
        }
        if id == crate::explorer::registry::REFRESH_FILES {
            if self.has_folder {
                self.scan(self.root.clone(), cx);
            }
            return;
        }
        if explorer_path_host::handles(id) {
            let from_tree = self.explorer.focus_handle(cx).contains_focused(window, cx);
            self.explorer_path_command(id, from_tree, cx);
            return;
        }
        // #28：欢迎页与首选项入口（齿轮菜单、命令面板）。
        if Self::is_welcome_command(id) {
            self.welcome_command(id, window, cx);
            return;
        }
        // #24：快速打开、命令面板、转到行。
        if crate::quick_access::registry::COMMANDS
            .iter()
            .any(|(cmd, _, _)| *cmd == id)
        {
            self.quick_access_command(id, window, cx);
            return;
        }
        if crate::review::registry::is_review_command(id) {
            self.review_command(id, window, cx);
            return;
        }
        // #27：状态栏条目的点击（选择器在下一帧打开，见 `status_host.rs`）。
        if crate::status_items::registry::is_status_command(id) {
            self.status_command(id, &Value::Null, cx);
            return;
        }
        self.command(id, cx);
    }
    fn zoom_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // #16 的窗口缩放（window.zoomLevel）同步到 #19 的代码视图：先按设置重读基准字号，
        // 再乘上窗口缩放系数。只重新整形可见行：文档、语法快照与工作区扫描结果都不变。
        let zoom = self.shell.zoom() as f64;
        for code in self.code_views() {
            code.update(cx, |code, cx| apply_zoom(code, zoom, cx));
        }
        self.review_zoom_changed(cx);
        cx.notify();
    }
}
impl Focusable for Workbench {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Groups, active tabs and reveals change through commands, clicks and the open service;
        // load them into the per-group code views before drawing.
        self.sync_views(cx);
        let hide_line_numbers = self.shell.zen_hides_line_numbers();
        for slot in self
            .views
            .values()
            .flat_map(|views| std::iter::once(&views.primary).chain(views.secondary.iter()))
        {
            if slot.code.read(cx).suppress_line_numbers != hide_line_numbers {
                slot.code.update(cx, |code, cx| {
                    code.suppress_line_numbers = hide_line_numbers;
                    cx.notify();
                });
            }
        }
        // 拖动结束（落在别处或取消）后不再显示分屏落点预览。
        if self.tab_drop.is_some() && !cx.has_active_drag() {
            self.tab_drop = None;
        }
        // #47：可保存文件与代码视图的编辑入口。
        self.sync_editing(cx);
        // A tab that finished loading in the background reports Ready once it is shown here.
        self.editor.flush_ready();
        // #26: outline, breadcrumbs and symbol requests follow the active editor.
        self.sync_outline(window, cx);
        // #24：最近打开、失去焦点时关闭、关闭后还焦点或运行选中的命令。
        self.sync_quick_access(window, cx);
        // #40：打开中的 C# 文档同步给查询路由的 BufferStates；F12 的画面计时。
        self.sync_nav(window, cx);
        // #25：搜索视图的全局上下文键与焦点。
        self.sync_search(window, cx);
        // #23：资源管理器自动定位当前文件、显示后接过焦点。
        self.sync_explorer(window, cx);
        // #41：代码视图换了文档时关闭它上面的速览。
        self.sync_peeks(cx);
        // #29：Markdown 预览实例（按需创建、拥有者、渲染、空闲回收、焦点）。
        self.sync_markdown(window, cx);
        self.sync_review(window, cx);
        // #28：主题实时预览跟随选中项、共用文件提示条、浮层关闭后的焦点。
        self.sync_welcome(window, cx);
        self.sync_settings(window, cx);
        // #60：引用视图的两个上下文键。
        self.sync_references(cx);
        self.sync_basket_editor_focus(window, cx);
        self.track_bookmark_focus(window, cx);
        if self.focus_group != Some(self.editor.focused) {
            let moved = self.focus_group.is_some();
            self.focus_group = Some(self.editor.focused);
            // Follow the focused group only while the keyboard is in the editor area.
            if moved && self.focus.contains_focused(window, cx) {
                self.focus_group_code(self.editor.focused, window, cx);
            }
        }
        if let Some((tab, start)) = self.switch_started {
            let shown = self.views[&self.editor.focused].primary.shown;
            if shown.is_some_and(|shown| shown.tab == tab) {
                self.switch_started = None;
                window.on_next_frame(move |_, _| {
                    println!(
                        "EDITOR_SWITCH_TO_PAINT_MS {:.3}",
                        start.elapsed().as_secs_f64() * 1000.0
                    );
                });
            }
        }
        if !self.first_frame {
            self.first_frame = true;
            let start = self.started;
            window.on_next_frame(move |window, cx| {
                println!(
                    "FIRSTFRAME_SINCE_PROCESS_MS {:.3}",
                    start.elapsed().as_secs_f64() * 1000.0
                );
                // #150：「可交互」埋点（预算 cold_start_interactive）。
                startup_probe::after_first_frame(start, window, cx);
                theme_host::after_first_frame(cx);
            });
            // #149：第一次更新检查排在**首帧之后**（冷启动预算不受影响）。
            self.start_update_checks(cx);
        }
        // #22：超大文件提示条、状态栏标记、索引进度、滚动估计与流式查找。
        self.sync_large_files(cx);
        self.sync_follow_tail(cx);
        self.sync_images(window, cx);
        // #27：状态栏右侧的文件状态条目（只在状态变化时重算，见 `status_host.rs`）。
        self.sync_status(window, cx);
        let workbench = shell::view::render(self, window, cx);
        let goto = self.goto_overlay(cx);
        let quick = self.quick_overlay(cx);
        let hover = self.nav_overlay(cx);
        let basket_menu = self.render_basket_menu(window, cx);
        // #28：颜色主题 / 打开最近的快速选择。
        let welcome = self.welcome_overlay(cx);
        // #76：「关于」浮层（在最上层，命令面板与欢迎页之上）。
        let comparison = self.compare_overlay(window, cx);
        let about = self.about_overlay(cx);
        let review_base_picker = self.review_base_picker_overlay();
        let review_ai_modal = self.review_ai_modal_overlay();
        // #302：快速输入、菜单及 tooltip 按实际相交区域裁切。
        self.sync_markdown_overlays(
            goto.is_some() || hover.is_some() || welcome.is_some() || self.review.has_overlay(),
            window,
            cx,
        );
        self.sync_review_canvas_overlays(
            goto.is_some()
                || hover.is_some()
                || welcome.is_some()
                || about.is_some()
                || comparison.is_some()
                || self.review.has_overlay(),
            window,
            cx,
        );
        let mut context = editor_actions::context(&self.editor)
            + self.breadcrumbs_context()
            + &self.nav_context()
            + &self.review_context();
        if self.has_structure_formatter() {
            context.push_str(
                " editorHasDocumentFormattingProvider editorHasDocumentSelectionFormattingProvider",
            );
        }
        if self.structured.marker.is_some() {
            context.push_str(" markersNavigationVisible");
        }
        if let Some(zen) = self.shell.zen_context() {
            context.push(' ');
            context.push_str(zen);
        }
        div()
            .size_full()
            .font_family("Segoe UI")
            // 从资源管理器拖进窗口的文件在本窗口打开，文件夹按「打开文件夹」处理（与 VS Code 相同）。
            .on_drop(cx.listener(|view, paths: &gpui::ExternalPaths, _, cx| {
                view.open_dropped(paths.paths().to_vec(), cx);
            }))
            .key_context(context.as_str())
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && (view.dismiss_review_ai_modal(cx)
                        || view.dismiss_basket_menu()
                        || view.follow_tail.title_menu.take().is_some()
                        || view.structured.context_menu.take().is_some()
                        || view.close_structured_marker(cx)
                        || view.cancel_structured_format()
                        || view.cancel_formatted_preview(cx)
                        || view
                            .code_view()
                            .clone()
                            .update(cx, |code, _| code.cancel_paste_format())
                        || view.nav.link_menu.take().is_some())
                {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|v, action: &editor_actions::EditorAction, _, cx| {
                    v.command(action.0, cx)
                }),
            )
            // #14: keys resolved by the keybinding service for commands without a module action.
            .on_action(cx.listener(|v, a: &crate::keys::RunCommand, window, cx| {
                if v.problem_panel_command(a.id.as_ref(), window, cx) {
                    return;
                }
                if crate::review::registry::is_review_command(a.id.as_ref()) {
                    v.review_command(a.id.as_ref(), window, cx);
                    return;
                }
                v.run_invocation(
                    Invocation {
                        id: a.id.as_ref().into(),
                        args: a.args.clone(),
                    },
                    cx,
                )
            }))
            .on_action(cx.listener(|v, a: &crate::keys::ChordStatus, _, cx| v.chord_status(a, cx)))
            // #36：rove.index.* 命令（键位服务分发来的 action）。
            .on_action(cx.listener(|v, _: &crate::index_status::Rebuild, _, cx| {
                v.index_command(crate::index_status::REBUILD, cx)
            }))
            .on_action(
                cx.listener(|v, _: &crate::index_status::ShowDetails, _, cx| {
                    v.index_command(crate::index_status::SHOW_DETAILS, cx)
                }),
            )
            .on_action(cx.listener(|v, _: &crate::index_status::OpenLog, _, cx| {
                v.index_command(crate::index_status::OPEN_LOG, cx)
            }))
            .on_action(cx.listener(
                |v, a: &crate::outline::registry::OutlineAction, window, cx| {
                    v.outline_command(a.0, window, cx)
                },
            ))
            .on_action(cx.listener(
                |v, a: &crate::quick_access::registry::QuickAccessAction, window, cx| {
                    v.quick_action_handler(a, window, cx)
                },
            ))
            // #40：C# 导航命令。
            .on_action(
                cx.listener(|v, a: &crate::nav::registry::NavAction, window, cx| {
                    v.nav_command(a.0, window, cx)
                }),
            )
            // #47：保存、另存为、全部保存、还原、新建未命名文档（#49 的命令）。
            .on_action(
                cx.listener(|v, a: &crate::save::registry::SaveAction, window, cx| {
                    v.save_command(a.0, window, cx)
                }),
            )
            // #25：全局搜索命令。
            .on_action(
                cx.listener(|v, a: &crate::search::registry::SearchAction, window, cx| {
                    v.search_command(a, window, cx)
                }),
            )
            // #23：资源管理器命令（焦点不在树里时，例如“在资源管理器中显示活动文件”）。
            .on_action(cx.listener(
                |v, a: &crate::explorer::registry::ExplorerAction, window, cx| {
                    v.explorer_command(a, window, cx)
                },
            ))
            // #29：Markdown 预览命令。
            // #27：状态栏条目的选择器命令（键位与命令面板分发来的 action）。
            .on_action(cx.listener(
                |v, a: &crate::status_items::registry::StatusAction, _, cx| {
                    v.status_command(a.0, &Value::Null, cx)
                },
            ))
            .on_action(
                cx.listener(|v, a: &crate::markdown::registry::MarkdownAction, _, cx| {
                    v.markdown_command(a.0, cx)
                }),
            )
            // #28：欢迎页与首选项入口的命令。
            .on_action(cx.listener(
                |v, a: &crate::welcome::registry::WelcomeAction, window, cx| {
                    v.welcome_command(a.0, window, cx)
                },
            ))
            .on_action(cx.listener(
                |v, a: &crate::settings_ui::registry::SettingsAction, window, cx| {
                    v.settings_command(a.0, window, cx)
                },
            ))
            .on_action(cx.listener(
                |v, _: &crate::navigation_history::ShowNavigationHistory, _, cx| {
                    v.show_history_panel(cx)
                },
            ))
            // #60：引用视图命令。
            .on_action(cx.listener(
                |v, a: &crate::references::registry::ReferencesAction, window, cx| {
                    v.references_action_handler(a, window, cx)
                },
            ))
            // #60：转到工作区中的符号（`Ctrl+T`）。
            .on_action(cx.listener(
                |v, a: &crate::workspace_symbols::WorkspaceSymbolsAction, window, cx| {
                    v.workspace_symbols_command(a.0, window, cx)
                },
            ))
            // #76：关于 Rove。
            .on_action(
                cx.listener(|v, a: &crate::about::registry::AboutAction, _, cx| {
                    v.about_command(a.0, cx)
                }),
            )
            // #149：检查更新 / 重启以更新。
            .on_action(
                cx.listener(|v, a: &crate::update::registry::UpdateAction, _, cx| {
                    v.update_command(a.0, cx)
                }),
            )
            .on_action(
                cx.listener(|v, a: &crate::review::registry::ReviewAction, window, cx| {
                    v.review_command(a.0, window, cx)
                }),
            )
            .child(workbench)
            .children(about)
            .children(goto)
            .children(quick)
            .children(hover)
            .children(basket_menu)
            .children(welcome)
            .children(comparison)
            .children(review_base_picker)
            .children(review_ai_modal)
    }
}
/// 工作台窗口的选项：标题、自绘标题栏（`window.titleBarStyle`），以及按这个工作区上次保存的
/// 布局恢复位置、大小与最大化状态（`window.restoreWindows`；保存的位置已不在任何显示器上时居中）。
/// 启动时的窗口和之后「打开文件夹」开的新窗口共用它，所以新窗口同样是自绘标题栏。
pub(super) fn window_options(
    store: &LayoutStore,
    settings: &dyn Settings,
    cx: &App,
) -> WindowOptions {
    // 布局文件只有几百字节：开窗口前读取。
    let layout = store.load();
    let read = |key: &'static str| {
        Key::<String>::new(key)
            .read(settings, &Scope::default())
            .unwrap_or_default()
    };
    let custom_title = read("window.titleBarStyle") != "native";
    let restore = read("window.restoreWindows") != "none";
    let saved = layout
        .window
        .filter(|_| restore)
        .map(|w| {
            (
                Bounds::new(point(px(w.x), px(w.y)), size(px(w.width), px(w.height))),
                w.maximized,
            )
        })
        .filter(|(b, _)| cx.displays().iter().any(|d| d.bounds().intersects(b)));
    let window_bounds = match saved {
        Some((b, true)) => WindowBounds::Maximized(b),
        Some((b, false)) => WindowBounds::Windowed(b),
        None => WindowBounds::Windowed(Bounds::centered(None, size(px(1200.0), px(800.0)), cx)),
    };
    WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(
                appearance::message(appearance::shared_strings().as_ref(), "app.title", &[]).into(),
            ),
            appears_transparent: custom_title,
            ..Default::default()
        }),
        ..Default::default()
    }
}
/// Launch the actual GPUI application. Path is session input, never persisted in repository data.
///
/// `settings` 是应用唯一的设置服务实例（`crate::app_settings::open`），窗口设置、工作台、主题、
/// 代码视图、打开服务与工作区扫描都用它。
pub fn launch(
    startup: crate::welcome::startup::Startup,
    settings: Arc<dyn Settings>,
    started: Instant,
) {
    launch_with_theme_extensions(startup, settings, started, None);
}

mod session_host;
mod theme_host;

pub fn launch_with_theme_extensions(
    startup: crate::welcome::startup::Startup,
    settings: Arc<dyn Settings>,
    started: Instant,
    extensions: Option<PathBuf>,
) {
    launch_internal(startup, settings, None, started, extensions);
}

pub fn launch_with_settings(
    startup: crate::welcome::startup::Startup,
    settings: Arc<rove_config::SettingsService>,
    started: Instant,
    extensions: Option<PathBuf>,
) {
    launch_internal(
        startup,
        settings.clone(),
        Some(settings),
        started,
        extensions,
    );
}

fn launch_internal(
    startup: crate::welcome::startup::Startup,
    settings: Arc<dyn Settings>,
    shared: Option<Arc<rove_config::SettingsService>>,
    started: Instant,
    extensions: Option<PathBuf>,
) {
    // #50：panic 与致命错误写一份本地崩溃日志（`%LOCALAPPDATA%\Rove\logs`，保留最近 10 份）。
    // 只保存在本地，不上传、不发起任何网络请求（FEATURES §10：遥测不做）。
    if let Some(state) = rove_buffer::hotexit::default_state_root(|key| std::env::var_os(key)) {
        rove_buffer::hotexit::crash::install_panic_hook(
            state.join(rove_buffer::hotexit::crash::LOGS_DIR),
        );
    }
    // 冷启动基准需要按参数指定的工程（无参测空窗口），也不替换用户的会话。
    let session_path = shared
        .as_ref()
        .filter(|_| !startup_probe::enabled())
        .and_then(|_| session_host::state_path());
    let starts_without_target = startup.is_empty_window();
    let startup = match &session_path {
        Some(path) => session_host::restore(startup, path, settings.as_ref()),
        None => startup,
    };
    let restoring_folders = starts_without_target && startup.folder.is_some();
    let root = startup.folder.clone().unwrap_or_default();
    // #29：Markdown 预览按 #6 报告的 Hwnd 方式嵌入 WebView2（不创建任何实例，只选渲染路径）。
    crate::markdown::prepare_hwnd_hosting();
    // #74：gpui 默认的 NullHttpClient 只返回错误、不记日志。换成 Rove 的客户端：
    // 拒绝一切请求并把方法与 URI 写进日志，违例无法悄悄发生（编译期的保证见 crates/rove-gpui-http-stub）。
    let application = Application::new().with_http_client(crate::net::blocked_http_client());
    application.run(move |cx: &mut App| {
        if let Some(path) = session_path {
            session_host::install(path, cx);
        }
        theme_host::start(extensions, settings.clone(), cx);
        if let Some(shared) = shared {
            crate::settings_ui::SharedSettings::install(shared, cx);
        }
        if let Err(e) = cx
            .text_system()
            .add_fonts(vec![Cow::Borrowed(shell::icons::FONT)])
        {
            eprintln!("codicons: {e}");
        }
        // #14：所有按键经键位服务解析（生成的 VS Code 默认键位 + 用户 keybindings.json）。
        crate::keys::init(cx);
        if let Some(path) = crate::keys::user_keybindings_path(std::env::args_os().skip(1)) {
            crate::keys::watch_user_file(path, cx);
        }
        let store = LayoutStore::for_workspace(&root);
        let window = cx
            .open_window(
                window_options(&store, settings.as_ref(), cx),
                |window, cx| {
                    cx.new(|cx| {
                        let mut view = Workbench::with_settings(
                            root.clone(),
                            started,
                            store,
                            settings.clone(),
                            cx,
                        )
                        .expect("valid editor settings");
                        Shell::attach_window(&mut view, window, cx);
                        theme_host::attach_window(&mut view, window, cx);
                        // #47：窗口关闭按钮先确认未保存的文档（替换上一行登记的回调，并做它原来的事）。
                        edit_host::attach_close_confirmation(&mut view, window, cx);
                        // #28：启动时的欢迎页（`workbench.startupEditor`；空窗口总是显示），
                        // 再按启动参数打开文件；本次打开的文件夹记进最近列表。
                        view.open_startup_editor(cx);
                        if startup.folder.is_some() {
                            view.note_recent(root, crate::welcome::recent::RecentKind::Folder);
                        }
                        view.open_startup_targets(&startup.files, cx);
                        view
                    })
                },
            )
            .expect("create window");
        window
            .update(cx, |v, window, cx| {
                window.focus(&v.focus);
                cx.activate(true);
            })
            .unwrap();
        // #28：一个窗口一个文件夹（FEATURES §6）：多余的文件夹参数各开一个窗口。
        for folder in &startup.extra_folders {
            let store = LayoutStore::for_workspace(folder);
            let settings = settings.clone();
            let folder = folder.clone();
            let options = window_options(&store, settings.as_ref(), cx);
            let opened = cx.open_window(options, |window, cx| {
                cx.new(|cx| {
                    let mut view =
                        Workbench::with_settings(folder.clone(), started, store, settings, cx)
                            .expect("valid editor settings");
                    Shell::attach_window(&mut view, window, cx);
                    theme_host::attach_window(&mut view, window, cx);
                    edit_host::attach_close_confirmation(&mut view, window, cx);
                    view.open_startup_editor(cx);
                    view.note_recent(folder, crate::welcome::recent::RecentKind::Folder);
                    view
                })
            });
            if let Err(e) = opened {
                eprintln!("welcome: cannot open window: {e}");
            }
        }
        if restoring_folders && !startup.extra_folders.is_empty() {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}

#[cfg(test)]
#[path = "workbench_shell_tests.rs"]
mod shell_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext};
    #[gpui::test]
    fn walking_skeleton_opens_csharp_through_real_window(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("First.cs"),
            "public class First {}\n// 中文😀\n",
        )
        .unwrap();
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert_eq!(v.explorer.read(cx).rows(cx).len(), 1)
        });
        click_tree_row(cx, 0);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v
                .editor
                .find(&Resource::Workspace(
                    WorkspacePath::new("First.cs").unwrap()
                ))
                .is_some());
            let opened = v.editor.active().current().and_then(Tab::opened).unwrap();
            assert_eq!(opened.document.text.lines().known, 3);
            let token = opened.syntax.as_ref().unwrap().tokens(Line(0)).unwrap();
            assert!(token.iter().any(|t| t.range.start().0 == 0
                && t.range.end().0 == 6
                && t.scopes.last().map(|s| s.as_ref()) == Some("storage.modifier.public.cs")));
            // #27：状态栏右侧的编码条目（骨架的“文件名 | 行数 | 编码”已被它替换）。
            assert_eq!(
                v.shell
                    .status_bar
                    .get(crate::status_items::registry::ENCODING)
                    .map(|e| e.text.as_str()),
                Some("UTF-8")
            );
        });
        // 代码视图已绘制首行：正文已整形，关键字区间按主题着色。
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        code.read_with(cx, |c, _| {
            let viewport = c.viewport().expect("code view laid out");
            assert_eq!(viewport.first_line, 0);
            assert!(c.last_frame().shaped >= 2, "{:?}", c.last_frame());
            assert_eq!(c.last_frame().placeholders, 0);
            let first = c.painted_text(0).expect("first line painted");
            assert_eq!(&*first, "public class First {}");
            let merged = c.merged_decorations(0).expect("syntax decorations");
            let keyword = merged.runs.iter().find(|r| r.range == (0..6)).unwrap();
            // Dark 2026（#10 正式主题引擎）：include 链中 dark_vs 的 `storage.modifier`
            // 比 2026-dark 的 `storage` 更具体，与 VS Code 一致取 #569cd6。
            assert_eq!(keyword.style.foreground, Some(Color(0x56, 0x9c, 0xd6, 255)));
        });
    }
    #[gpui::test]
    fn directory_expansion_replacement_and_virtual_scroll(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("src")).unwrap();
        std::fs::write(
            folder.path().join("src/a.cs"),
            "public class A {}\n".repeat(500),
        )
        .unwrap();
        std::fs::write(folder.path().join("src/b.cs"), "public class B {}\n").unwrap();
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        click_tree_row(cx, 0);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.explorer.read(cx).rows(cx).len(), 3)
        });
        click_tree_row(cx, 1);
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.editor
                    .active()
                    .current()
                    .and_then(Tab::opened)
                    .unwrap()
                    .document
                    .text
                    .lines()
                    .known,
                501
            );
        });
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        code.read_with(cx, |c, _| {
            let frame = c.last_frame();
            assert!(frame.visible_lines > 0);
            assert!(frame.visible_lines < 100, "只布局可见行：{frame:?}");
        });
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(400.0), px(100.0)),
            delta: ScrollDelta::Lines(point(0.0, -20.0)),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        cx.run_until_parked();
        code.read_with(cx, |c, _| assert_eq!(c.viewport().unwrap().first_line, 20));
        click_tree_row(cx, 2);
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.editor.active().current().map(|tab| match &tab.resource {
                    Resource::Workspace(p) => p.as_str().to_owned(),
                    other => format!("{other:?}"),
                }),
                Some("src/b.cs".to_owned())
            );
        });
        code.read_with(cx, |c, _| {
            assert_eq!(c.scroll_position().top, 0.0);
            assert_eq!(c.viewport().unwrap().first_line, 0);
            assert_eq!(&*c.painted_text(0).unwrap(), "public class B {}");
        });
    }
    /// #14 entry point: keybindings.json → real GPUI key events → command dispatch. Covers user
    /// overrides of workbench keys (formerly bound by each module), `-command` removal, unknown
    /// commands, chords with Esc and timeout, and a registered command reporting status.
    #[gpui::test]
    fn keybindings_json_keys_dispatch_commands(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let keybindings = user.path().join("keybindings.json");
        std::fs::write(
            &keybindings,
            r#"// shared with VS Code
            [
                { "key": "ctrl+p", "command": "-workbench.action.quickOpen" },
                { "key": "ctrl+k ctrl+o", "command": "rove.contextBasket.add" },
                { "key": "ctrl+b", "command": "-workbench.action.toggleSidebarVisibility" },
                { "key": "ctrl+alt+b", "command": "workbench.action.toggleSidebarVisibility" },
                { "key": "f5", "command": "workbench.action.debug.start" },
            ]"#,
        )
        .unwrap();
        cx.update(|cx| crate::keys::watch_user_file(keybindings, cx));
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.read(cx).focus));
        // Default ctrl+p removed by the user file: nothing happens (no status message).
        cx.simulate_keystrokes("ctrl-p");
        view.read_with(cx, |v, _| assert_eq!(v.status(), ""));
        // Unknown command in the file is ignored without an error.
        cx.simulate_keystrokes("f5");
        view.read_with(cx, |v, _| assert_eq!(v.status(), ""));
        // A workbench key (#16) rebound by the user: the old key no longer toggles the side bar.
        cx.simulate_keystrokes("ctrl-b");
        view.read_with(cx, |v, _| assert!(v.shell.layout.sidebar_visible));
        cx.simulate_keystrokes("ctrl-alt-b");
        view.read_with(cx, |v, _| assert!(!v.shell.layout.sidebar_visible));
        cx.simulate_keystrokes("ctrl-alt-b");
        view.read_with(cx, |v, _| assert!(v.shell.layout.sidebar_visible));
        // Defaults still apply to keys the user did not touch (#16's ctrl+j toggles the panel).
        let panel = view.read_with(cx, |v, _| v.shell.layout.panel_visible);
        cx.simulate_keystrokes("ctrl-j");
        view.read_with(cx, |v, _| assert_ne!(v.shell.layout.panel_visible, panel));
        // User chord: pending status, then the basket reports that there is no active file.
        cx.simulate_keystrokes("ctrl-k");
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.status(),
                v.label("keybindings.chordPending", &[("keys", "ctrl+k".into())])
            )
        });
        cx.simulate_keystrokes("ctrl-o");
        view.read_with(cx, |v, _| {
            assert_eq!(v.status(), v.label("contextBasket.noFile", &[]))
        });
        // Escape aborts a pending chord.
        cx.simulate_keystrokes("ctrl-k escape");
        cx.update(|window, cx| {
            assert!(crate::keys::pending_chord(window, cx).is_empty());
            assert_eq!(
                view.read(cx).status(),
                view.read(cx).label(
                    "keybindings.chordAborted",
                    &[("keys", "ctrl+k escape".into())]
                )
            );
        });
        // A pending chord times out after 5 seconds; the next key starts fresh.
        cx.simulate_keystrokes("ctrl-k");
        cx.executor()
            .advance_clock(rove_commands::chord::CHORD_TIMEOUT);
        cx.run_until_parked();
        cx.update(|window, cx| assert!(crate::keys::pending_chord(window, cx).is_empty()));
        cx.simulate_keystrokes("ctrl-alt-b");
        view.read_with(cx, |v, _| assert!(!v.shell.layout.sidebar_visible));
        // Menus show the effective key (user override included).
        cx.update(|_, cx| {
            assert_eq!(
                crate::keys::key_label("workbench.action.toggleSidebarVisibility", cx).as_deref(),
                Some("Ctrl+Alt+B")
            )
        });
    }
}

#[cfg(test)]
#[path = "workbench_settings_tests.rs"]
mod settings_tests;

#[cfg(test)]
#[path = "workbench_index_tests.rs"]
mod index_tests;

mod type_panel;
