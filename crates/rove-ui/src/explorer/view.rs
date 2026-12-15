//! 资源管理器的窗口状态与绘制（#23，GPUI）：#18 `ListView` 的包装。
//!
//! 数据来自 [`ExplorerSource`]（#15 的工作区），渲染、虚拟化、缩进、缩进参考线、粘性滚动、键盘导航与
//! 查找过滤全部复用 #18 的树组件；这里只做数据适配、行渲染（图标、紧凑文件夹分段、装饰）、
//! 资源管理器自己的命令与上下文键。
use super::{
    decorations::{
        decorate, Badge, DecorationColor, DecorationProvider, ProblemDecorations,
        ReadOnlyDecorations,
    },
    model::{
        chain_paths, is_error_id, AutoReveal, ExplorerSettings, ExplorerSource, Refresh,
        SETTING_KEYS,
    },
    registry::{self, context as ck, ExplorerAction},
};
use crate::file_icons::FileIcons;
use crate::{
    list_widget::{
        options::ListOptions,
        tree::{Children, TreeModel, TreeSource},
        view::{
            default_row, highlighted_label, hsla, EmptyState, ListView, ListViewEvent, RowContext,
            RowRenderer,
        },
        widget::{ListEvent, ListWidget, RowHeight},
    },
    lists::{ItemId, Row},
    outline::view::codicon,
};
use gpui::{
    div, prelude::*, px, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    KeyContext, Render, SharedString, Window,
};
use rove_base::WorkspacePath;
use rove_config::Settings;
use rove_i18n::{Message, Strings};
use rove_theme::{file_icons::IconTarget, Theme, ThemeKind};
use rove_workspace::{FileEvent, Workspace};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use super::{
    branch_history::{Change, Changes},
    worktree_status::{self, Statuses},
};
#[path = "branch_view.rs"]
mod branch_view;
mod file_menu;
mod name_edit;

/// 行高（与 #2 骨架一致；缩放由窗口整体处理）。
pub const ROW_HEIGHT: f32 = 24.0;
const ICON: f32 = 16.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerUndo {
    Created {
        path: WorkspacePath,
        stamp: rove_workspace::file_operations::EntryStamp,
        directory: bool,
    },
    Renamed {
        source: WorkspacePath,
        target: WorkspacePath,
        stamp: rove_workspace::file_operations::EntryStamp,
    },
}

/// 资源管理器对宿主的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerEvent {
    /// 打开文件（经 #17 的打开文档服务）。
    Open {
        path: WorkspacePath,
        preserve_focus: bool,
        /// false = 预览标签（单击）。
        pinned: bool,
        side: bool,
    },
    /// 空状态按钮的命令 ID（`workbench.action.files.openFolder`）。
    Command(Arc<str>),
    AddToBasket(Vec<WorkspacePath>),
    NameRenameStarted {
        from: WorkspacePath,
        to: WorkspacePath,
    },
    NameRenameFinished {
        from: WorkspacePath,
        moved: Option<(
            WorkspacePath,
            Option<rove_workspace::file_operations::EntryStamp>,
        )>,
    },
    UndoRecorded(Vec<ExplorerUndo>),
    MoveDropped {
        paths: Vec<WorkspacePath>,
        parent: Option<WorkspacePath>,
    },
}

/// 没有打开文件夹时的空树。
struct NoFolder;
impl TreeSource for NoFolder {
    fn children(&self, _: Option<&ItemId>) -> Children {
        Children::Ready(Arc::from([]))
    }
}

/// 行渲染读取的共享状态（渲染闭包在 GPUI 的单线程里运行）。
struct RenderState {
    file_icons: FileIcons,
    theme_kind: ThemeKind,
    name_edit: Option<name_edit::NameEdit>,
    cut_paths: std::collections::BTreeSet<String>,
    changes: Changes,
    worktree: WorktreeTree,
    showing_branch: bool,
    providers: Vec<Arc<dyn DecorationProvider>>,
    badges: bool,
    colors: bool,
    /// 紧凑文件夹行当前聚焦的段：(行 ID, 段下标)。
    segment: Option<(Arc<str>, usize)>,
}

#[derive(Default)]
struct WorktreeTree {
    statuses: Arc<Statuses>,
    entries: Arc<super::model::BranchEntries>,
    dirs: std::collections::BTreeSet<String>,
}

impl WorktreeTree {
    fn new(statuses: Arc<Statuses>, workspace: &dyn Workspace, hide_meta_files: bool) -> Self {
        let settings = ExplorerSettings {
            hide_meta_files,
            ..ExplorerSettings::default()
        };
        let mut paths = statuses
            .files
            .values()
            .filter(|(path, _)| {
                settings.shows(&rove_workspace::Entry {
                    path: path.clone(),
                    kind: rove_workspace::EntryKind::File,
                })
            })
            .map(|(path, status)| {
                let change = if status.deleted {
                    Change::Deleted
                } else {
                    status.staged.unwrap_or(Change::Modified)
                };
                (path.as_str().to_owned(), change)
            })
            .collect();
        let entries = super::branch_tree::entries(&mut paths, workspace);
        let dirs = entries
            .keys()
            .filter(|path| !path.is_empty())
            .map(|path| rove_workspace::fold_key(path))
            .collect();
        Self {
            statuses,
            entries: Arc::new(entries),
            dirs,
        }
    }
}

impl RenderState {
    fn worktree_status(&self, path: &str) -> Option<worktree_status::Status> {
        if self.showing_branch || self.worktree.statuses.files.is_empty() {
            return None;
        }
        self.worktree
            .statuses
            .files
            .get(&rove_workspace::fold_key(path))
            .map(|(_, status)| *status)
    }
}

pub struct ExplorerView {
    worktree_only: bool,
    worktree_hide_meta: Arc<std::sync::atomic::AtomicBool>,
    branch_filter: branch_view::Filter,
    operations_folder: Option<Arc<rove_workspace::Folder>>,
    operation_saves: Option<(
        std::path::PathBuf,
        Rc<RefCell<crate::save::controller::SaveController>>,
    )>,
    files_enable_trash: bool,
    drag_enabled: bool,
    auto_open_dropped: bool,
    menu_open: bool,
    menu_anchor: Option<gpui::Point<gpui::Pixels>>,
    menu_basket_paths: Vec<WorkspacePath>,
    theme_for_name_edit: Arc<dyn Theme>,
    rename_or_create_reveal: Option<WorkspacePath>,
    list: Entity<ListView>,
    render: Rc<RefCell<RenderState>>,
    source: Option<Arc<ExplorerSource>>,
    workspace: Option<Arc<dyn Workspace>>,
    worktree_task: Option<gpui::Task<()>>,
    settings: ExplorerSettings,
    strings: Arc<dyn Strings>,
    problems: Arc<ProblemDecorations>,
    /// 紧凑文件夹行内聚焦的段：(行 ID, 段下标)；行不是当前聚焦行时视为最后一段。
    segment: Option<(Arc<str>, usize)>,
    /// 视图还没有尺寸时推迟的“滚动到可见”。
    pending_reveal: Option<ItemId>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<ExplorerEvent> for ExplorerView {}

/// 文件图标主题完成后台初始化前使用的内置 codicon。
pub fn file_icon(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "cs" | "rs" | "js" | "ts" | "jsx" | "tsx" | "py" | "c" | "cc" | "cpp" | "h" | "hpp"
        | "java" | "go" | "lua" | "sh" | "ps1" | "bat" | "cmd" | "shader" | "cginc" | "hlsl"
        | "glsl" | "compute" | "xml" | "yaml" | "yml" | "toml" | "uxml" | "uss" | "asmdef"
        | "asmref" | "csproj" | "sln" | "html" | "css" | "ini" | "cfg" => "file-code",
        "json" => "json",
        "md" | "markdown" | "txt" | "log" | "rtf" => "file-text",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "psd" | "tga" | "tif" | "tiff" | "webp"
        | "svg" | "ico" | "exr" | "hdr" | "wav" | "mp3" | "ogg" | "mp4" | "mov" | "avi" => {
            "file-media"
        }
        "pdf" => "file-pdf",
        "zip" | "7z" | "rar" | "gz" | "tar" | "unitypackage" => "file-zip",
        "dll" | "exe" | "so" | "bin" | "pdb" | "obj" | "a" | "lib" => "file-binary",
        _ => "file",
    }
}

fn explorer_flag(settings: &dyn Settings, id: &'static str) -> bool {
    rove_config::Key::<bool>::new(id)
        .read(settings, &rove_config::Scope::default())
        .unwrap_or(true)
}

fn color_of(theme: &dyn Theme, key: &str) -> Option<Hsla> {
    theme.color(key).ok().flatten().map(hsla)
}

fn row_renderer(state: Rc<RefCell<RenderState>>, theme: Arc<dyn Theme>) -> RowRenderer {
    Rc::new(move |ctx: &RowContext, window: &mut Window, cx: &mut App| {
        use crate::list_widget::tree::RowKind;
        if ctx.kind != RowKind::Item {
            return default_row(ctx, window, cx);
        }
        let row = ctx.row;
        let state = state.borrow();
        if let Some(element) = state
            .name_edit
            .as_ref()
            .and_then(|edit| edit.row(&row.id, &*theme, ctx.strings))
        {
            return element;
        }
        // 读取失败的提示行：一句话原因，不是文件。
        if is_error_id(&row.id.0) {
            return div()
                .pl(px(ICON + 4.0))
                .text_color(
                    ctx.colors
                        .deemphasized_fg
                        .unwrap_or_else(gpui::transparent_black),
                )
                .child(SharedString::from(row.label.to_string()))
                .into_any_element();
        }
        let is_dir = row.expandable;
        let paths = if is_dir {
            chain_paths(&row.id.0, &row.label)
        } else {
            vec![row.id.0.to_string()]
        };
        let decoration = paths
            .last()
            .and_then(|p| WorkspacePath::new(p).ok())
            .and_then(|p| decorate(&state.providers, &p, is_dir));
        let worktree_status = (!is_dir)
            .then(|| state.worktree_status(&row.id.0))
            .flatten();
        let worktree_dir = is_dir
            && !state.showing_branch
            && !state.worktree.dirs.is_empty()
            && paths.iter().any(|path| {
                state
                    .worktree
                    .dirs
                    .contains(&rove_workspace::fold_key(path))
            });
        let cut_color = paths
            .iter()
            .any(|path| state.cut_paths.contains(&rove_workspace::fold_key(path)))
            .then(|| color_of(&*theme, "list.deemphasizedForeground"))
            .flatten();
        let name_color = decoration
            .and_then(|d| d.color)
            .filter(|_| state.colors)
            .and_then(|c| {
                color_of(
                    &*theme,
                    match c {
                        DecorationColor::Error => "list.errorForeground",
                        DecorationColor::Warning => "list.warningForeground",
                        DecorationColor::Deemphasized => "list.deemphasizedForeground",
                    },
                )
            });
        let name_color = name_color.or_else(|| {
            worktree_status
                .filter(|_| state.colors)
                .and_then(|status| color_of(&*theme, status.color_key()))
                .or_else(|| {
                    (worktree_dir && state.colors)
                        .then(|| color_of(&*theme, "list.warningForeground"))
                        .flatten()
                })
        });
        let mut left = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .flex_1()
            .overflow_hidden();
        let twistie = if is_dir && !state.file_icons.hides_explorer_arrows() {
            if row.expanded {
                "chevron-down"
            } else {
                "chevron-right"
            }
        } else {
            ""
        };
        left = left.child(codicon(twistie, px(ICON), None));
        let name = row.label.rsplit('/').next().unwrap_or(&row.label);
        let (icon, key) = if is_dir {
            (
                if row.expanded {
                    "folder-opened"
                } else {
                    "folder"
                },
                "symbolIcon.folderForeground",
            )
        } else {
            (file_icon(name), "symbolIcon.fileForeground")
        };
        let language = (!is_dir)
            .then(|| rove_syntax::highlight::language_for_path(std::path::Path::new(name), None));
        let target = if is_dir {
            IconTarget::Folder {
                name,
                expanded: row.expanded,
                root: false,
            }
        } else {
            IconTarget::File {
                name,
                language: language.as_deref(),
            }
        };
        left = left.children(
            state
                .file_icons
                .element(target, state.theme_kind, ICON, || {
                    codicon(icon, px(ICON), color_of(&*theme, key))
                }),
        );
        let segments = if is_dir {
            row.label.split('/').count()
        } else {
            1
        };
        let mut label = div().flex().items_center().min_w_0().overflow_hidden();
        if segments > 1 && ctx.highlights.is_empty() {
            // 紧凑文件夹：每一段单独显示，聚焦的段高亮（`home` / `end` / `left` / `right` 在段间移动）。
            let focused = state
                .segment
                .as_ref()
                .filter(|(id, _)| *id == row.id.0)
                .map(|(_, i)| *i);
            for (i, part) in row.label.split('/').enumerate() {
                if i > 0 {
                    label = label.child(SharedString::from("/"));
                }
                let mut segment = div()
                    .flex_shrink_0()
                    .child(SharedString::from(part.to_owned()));
                if ctx.focused && ctx.list_focused && focused == Some(i) {
                    segment = segment
                        .border_b_1()
                        .border_color(ctx.colors.focus_outline.unwrap_or_else(gpui::white));
                }
                label = label.child(segment);
            }
        } else {
            label = label.child(highlighted_label(ctx));
        }
        if let Some(color) = cut_color.or(name_color) {
            label = label.text_color(color);
        }
        left = left.child(label);
        let mut el = div().flex().items_center().w_full().child(left);
        if let (true, Some(Badge::Lock)) = (state.badges, decoration.and_then(|d| d.badge)) {
            el = el.child(codicon(
                "lock-small",
                px(ICON),
                color_of(&*theme, "list.deemphasizedForeground"),
            ));
        } else if let (true, Some(Badge::Count(n))) =
            (state.badges, decoration.and_then(|d| d.badge))
        {
            let mut badge = div()
                .flex_shrink_0()
                .pl(px(6.))
                .child(SharedString::from(n.to_string()));
            if let Some(color) = name_color {
                badge = badge.text_color(color);
            }
            el = el.child(badge);
        }
        if let Some(change) = state.changes.get(row.id.0.as_ref()).filter(|_| !is_dir) {
            let key = match change {
                Change::Added => "list.highlightForeground",
                Change::Modified => "list.warningForeground",
                Change::Deleted => "list.errorForeground",
            };
            el = el.child(
                div()
                    .pl(px(6.))
                    .flex_shrink_0()
                    .text_color(color_of(&*theme, key).unwrap_or_else(gpui::white))
                    .child(change.badge()),
            );
        }
        if worktree_dir && state.badges {
            el = el.child(
                div()
                    .pl(px(6.))
                    .flex_shrink_0()
                    .text_color(
                        color_of(&*theme, "list.warningForeground").unwrap_or_else(gpui::white),
                    )
                    .child(codicon("circle-filled", px(8.), None)),
            );
        }
        if let Some(status) = worktree_status.filter(|_| state.badges) {
            let text = ctx
                .strings
                .text(&Message::key(status.message_key()))
                .unwrap_or_default();
            let background = color_of(&*theme, "editorWidget.background");
            let foreground = color_of(&*theme, "editorWidget.foreground");
            let border = color_of(&*theme, "editorWidget.border");
            el = el.child(
                div()
                    .id("git-worktree-status")
                    .pl(px(6.))
                    .flex_shrink_0()
                    .text_color(color_of(&*theme, status.color_key()).unwrap_or_else(gpui::white))
                    .tooltip(move |_, cx| {
                        cx.new(|_| GitStatusTooltip {
                            text: text.clone().into(),
                            background,
                            foreground,
                            border,
                        })
                        .into()
                    })
                    .child(status.badge()),
            );
        }
        el.into_any_element()
    })
}

struct GitStatusTooltip {
    text: SharedString,
    background: Option<Hsla>,
    foreground: Option<Hsla>,
    border: Option<Hsla>,
}

impl Render for GitStatusTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(self.background.unwrap_or_else(gpui::black))
            .text_color(self.foreground.unwrap_or_else(gpui::white))
            .when_some(self.border, |div, border| {
                div.border_1().border_color(border)
            })
            .child(self.text.clone())
    }
}

impl ExplorerView {
    pub fn new(
        theme: Arc<dyn Theme>,
        strings: Arc<dyn Strings>,
        settings: &dyn Settings,
        cx: &mut Context<Self>,
    ) -> Self {
        let explorer = ExplorerSettings::read(settings);
        let render = Rc::new(RefCell::new(RenderState {
            name_edit: None,
            cut_paths: std::collections::BTreeSet::new(),
            changes: Changes::new(),
            worktree: WorktreeTree::default(),
            showing_branch: false,
            file_icons: FileIcons::default(),
            theme_kind: ThemeKind::Dark,
            providers: Vec::new(),
            badges: explorer.badges,
            colors: explorer.colors,
            segment: None,
        }));
        let options = ListOptions::read(settings);
        let drag_enabled = cfg!(windows) && explorer_flag(settings, "explorer.enableDragAndDrop");
        let auto_open_dropped = explorer_flag(settings, "explorer.autoOpenDroppedFile");
        let renderer = row_renderer(render.clone(), theme.clone());
        let theme_for_name_edit = theme.clone();
        let list = cx.new(|cx| {
            let widget = ListWidget::tree(
                TreeModel::new(Arc::new(NoFolder)),
                RowHeight::Fixed(ROW_HEIGHT),
                options,
            );
            let mut view = ListView::new(widget, theme, strings.clone(), cx);
            view.set_renderer(renderer);
            view.drag_and_drop = drag_enabled;
            view
        });
        let subscriptions = vec![
            cx.subscribe(&list, |this, _, event: &ListEvent, cx| {
                this.list_event(event, cx)
            }),
            cx.subscribe(&list, |this, _, event: &ListViewEvent, cx| match event {
                ListViewEvent::EmptyAction(command) => {
                    cx.emit(ExplorerEvent::Command(command.clone()))
                }
                ListViewEvent::Drop {
                    items,
                    target,
                    position,
                } => this.file_drop(items, target.as_ref(), *position, cx),
            }),
        ];
        let mut view = Self {
            worktree_only: false,
            worktree_hide_meta: Arc::new(std::sync::atomic::AtomicBool::new(
                explorer.hide_meta_files,
            )),
            branch_filter: branch_view::Filter::new(cx),
            operations_folder: None,
            operation_saves: None,
            files_enable_trash: rove_config::Key::<bool>::new("files.enableTrash")
                .read(settings, &rove_config::Scope::default())
                .unwrap_or(true),
            theme_for_name_edit,
            drag_enabled,
            auto_open_dropped,
            menu_open: false,
            menu_anchor: None,
            menu_basket_paths: Vec::new(),
            rename_or_create_reveal: None,
            list,
            render,
            source: None,
            workspace: None,
            worktree_task: None,
            settings: explorer,
            strings,
            problems: Arc::new(ProblemDecorations::default()),
            segment: None,
            pending_reveal: None,
            _subscriptions: subscriptions,
        };
        view.show_empty_state(true, cx);
        view
    }

    pub fn settings(&self) -> &ExplorerSettings {
        &self.settings
    }

    /// 问题面板（R60）把错误 / 警告数写进这里；合并前为空。
    pub fn problems(&self) -> &Arc<ProblemDecorations> {
        &self.problems
    }

    pub fn list(&self) -> &Entity<ListView> {
        &self.list
    }

    pub fn has_workspace(&self) -> bool {
        self.workspace.is_some()
    }

    pub fn source(&self) -> Option<&Arc<ExplorerSource>> {
        self.source.as_ref()
    }

    fn show_empty_state(&mut self, on: bool, cx: &mut Context<Self>) {
        let empty = on.then(|| EmptyState {
            message: Message::key("explorer.empty"),
            actions: vec![(
                Message::key("explorer.openFolder"),
                registry::OPEN_FOLDER.into(),
            )],
        });
        self.list.update(cx, |list, cx| {
            list.set_empty_state(empty);
            cx.notify();
        });
    }

    /// 展开着的目录（链尾路径），重建树之后按路径还原。
    fn expanded_paths(&self, cx: &App) -> Vec<WorkspacePath> {
        let list = self.list.read(cx);
        let rows = list.widget.display_rows(0..list.widget.len());
        rows.iter()
            .filter(|r| r.expandable && r.expanded)
            .filter_map(|r| chain_paths(&r.id.0, &r.label).pop())
            .filter_map(|p| WorkspacePath::new(&p).ok())
            .collect()
    }

    /// 换工作区（首次、`files.exclude` 变化后重新扫描，或 `None` = 没有打开文件夹）。
    /// 展开状态、选中与焦点按路径保留。
    pub fn set_workspace(&mut self, workspace: Option<Arc<dyn Workspace>>, cx: &mut Context<Self>) {
        let expanded = self.expanded_paths(cx);
        let selected = self.list.read(cx).widget.selected_ids();
        let workspace_changed = match (&self.workspace, &workspace) {
            (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        if workspace_changed {
            self.restart_worktree_status(workspace.clone(), cx);
        }
        self.render.borrow_mut().showing_branch = self.branch_filter.enabled;
        let Some(workspace) = workspace else {
            self.source = None;
            self.workspace = None;
            self.render.borrow_mut().providers.clear();
            self.list.update(cx, |list, cx| {
                list.widget
                    .update_tree(|t| *t = TreeModel::new(Arc::new(NoFolder)));
                list.widget.take_events();
                cx.notify();
            });
            self.show_empty_state(true, cx);
            return;
        };
        self.workspace = Some(workspace.clone());
        let entries = if self.worktree_only {
            Some(self.render.borrow().worktree.entries.clone())
        } else {
            self.filtered_entries().map(Arc::new)
        };
        let source = Arc::new(
            ExplorerSource::new(
                workspace.clone(),
                self.settings.clone(),
                self.strings.clone(),
            )
            .with_branch_entries(entries),
        );
        self.render.borrow_mut().providers = vec![
            Arc::new(ReadOnlyDecorations(workspace.clone())),
            self.problems.clone(),
        ];
        self.source = Some(source.clone());
        self.workspace = Some(workspace);
        self.show_empty_state(false, cx);
        if self.worktree_only
            || (self.branch_filter.enabled
                && !self.branch_filter.busy
                && !self.branch_filter.failed)
        {
            let empty_key = if self.worktree_only {
                "explorer.git.empty"
            } else {
                "explorer.branch.empty"
            };
            self.list.update(cx, |list, cx| {
                list.set_empty_state(Some(EmptyState {
                    message: Message::key(empty_key),
                    actions: Vec::new(),
                }));
                cx.notify();
            });
        }
        self.list.update(cx, |list, cx| {
            list.widget
                .update_tree(|t| *t = TreeModel::new(source.clone()));
            for path in &expanded {
                if let Some(plan) = source.reveal_plan(path) {
                    for id in plan.expand.iter().chain(std::iter::once(&plan.target)) {
                        let _ = list.widget.expand_id(id, true);
                    }
                }
            }
            list.widget.select_ids(&selected);
            list.widget.take_events();
            cx.notify();
        });
        cx.notify();
    }

    fn restart_worktree_status(
        &mut self,
        workspace: Option<Arc<dyn Workspace>>,
        cx: &mut Context<Self>,
    ) {
        self.worktree_task = None;
        self.render.borrow_mut().worktree = WorktreeTree::default();
        let (Some(workspace), Some(folder)) = (workspace, self.operations_folder.as_ref()) else {
            return;
        };
        let root = folder.root().to_owned();
        let hide_meta = self.worktree_hide_meta.clone();
        let executor = cx.background_executor().clone();
        let timer = executor.clone();
        let (send, receive) = async_channel::bounded(1);
        let worker = executor.spawn(async move {
            let Ok(mut reader) = worktree_status::Reader::open(root) else {
                return;
            };
            let mut published = Arc::new(Statuses::default());
            let mut previous_hide = None;
            loop {
                let hide = hide_meta.load(std::sync::atomic::Ordering::Relaxed);
                let mut changed = previous_hide != Some(hide);
                if let Ok(Some(statuses)) = reader.refresh(&*workspace) {
                    if *published != statuses {
                        published = Arc::new(statuses);
                        changed = true;
                    }
                }
                if changed {
                    previous_hide = Some(hide);
                    let tree = WorktreeTree::new(published.clone(), &*workspace, hide);
                    if send.send(tree).await.is_err() {
                        return;
                    }
                }
                // Git metadata lives outside the workspace file watcher (including linked worktrees).
                timer.timer(Duration::from_secs(1)).await;
            }
        });
        self.worktree_task = Some(cx.spawn(async move |this, cx| {
            let _worker = worker;
            while let Ok(tree) = receive.recv().await {
                if this
                    .update(cx, |view, cx| {
                        let showing_branch = {
                            let mut state = view.render.borrow_mut();
                            state.worktree = tree;
                            state.showing_branch
                        };
                        if view.worktree_only {
                            view.set_workspace(view.workspace.clone(), cx);
                        } else if !showing_branch {
                            view.list.update(cx, |_, cx| cx.notify());
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn is_deleted_row(&self, path: &str) -> bool {
        let state = self.render.borrow();
        state.changes.get(path) == Some(&Change::Deleted)
            || (self.worktree_only
                && state
                    .worktree_status(path)
                    .is_some_and(|status| status.deleted))
    }

    fn toggle_worktree_only(&mut self, cx: &mut Context<Self>) {
        self.worktree_only = !self.worktree_only;
        if self.worktree_only {
            self.leave_branch_mode();
        }
        self.set_workspace(self.workspace.clone(), cx);
    }

    #[cfg(test)]
    pub(crate) fn worktree_folder_marked(&self, path: &str) -> bool {
        let state = self.render.borrow();
        !state.showing_branch
            && state
                .worktree
                .dirs
                .contains(&rove_workspace::fold_key(path))
    }

    #[cfg(test)]
    pub(crate) fn worktree_badge(&self, path: &str) -> Option<(&'static str, &'static str)> {
        let state = self.render.borrow();
        state
            .worktree_status(path)
            .filter(|_| state.badges)
            .map(|status| (status.badge(), status.message_key()))
    }

    /// 设置变化：排序、紧凑文件夹等影响数据的设置重建树，徽标与颜色只影响绘制。
    pub(crate) fn set_file_icons(
        &mut self,
        icons: FileIcons,
        kind: ThemeKind,
        cx: &mut Context<Self>,
    ) {
        let mut render = self.render.borrow_mut();
        render.file_icons = icons;
        render.theme_kind = kind;
        drop(render);
        self.list.update(cx, |_, cx| cx.notify());
    }

    pub fn reload_settings(&mut self, settings: &dyn Settings, cx: &mut Context<Self>) {
        self.files_enable_trash = rove_config::Key::<bool>::new("files.enableTrash")
            .read(settings, &rove_config::Scope::default())
            .unwrap_or(true);
        self.drag_enabled = cfg!(windows) && explorer_flag(settings, "explorer.enableDragAndDrop");
        self.auto_open_dropped = explorer_flag(settings, "explorer.autoOpenDroppedFile");
        let new = ExplorerSettings::read(settings);
        let rebuild = new.compact_folders != self.settings.compact_folders
            || new.hide_meta_files != self.settings.hide_meta_files
            || new.sort != self.settings.sort
            || new.lexicographic != self.settings.lexicographic
            || new.reverse != self.settings.reverse;
        {
            let mut render = self.render.borrow_mut();
            render.badges = new.badges;
            render.colors = new.colors;
        }
        self.settings = new;
        self.worktree_hide_meta.store(
            self.settings.hide_meta_files,
            std::sync::atomic::Ordering::Relaxed,
        );
        let options = ListOptions::read(settings);
        self.list.update(cx, |list, cx| {
            list.drag_and_drop = self.drag_enabled;
            list.set_options(options, cx);
        });
        if rebuild {
            let workspace = self.workspace.clone();
            self.set_workspace(workspace, cx);
        }
        cx.notify();
    }

    /// 这批设置键里有没有资源管理器关心的。
    pub fn cares_about(keys: &std::collections::BTreeSet<Arc<str>>) -> bool {
        keys.iter().any(|k| {
            matches!(
                k.as_ref(),
                "files.enableTrash" | "explorer.enableDragAndDrop" | "explorer.autoOpenDroppedFile"
            ) || SETTING_KEYS.contains(&&**k)
                || k.starts_with("workbench.list.")
                || k.starts_with("workbench.tree.")
        })
    }

    /// 文件事件的增量应用：只重新装填受影响的节点，展开状态与选中项按 ID 保留。
    pub fn files_changed(&mut self, events: &[FileEvent], cx: &mut Context<Self>) {
        if self.branch_filter.enabled || self.worktree_only {
            return;
        }
        // Changed also carries file attributes. Preserve permission badges and
        // keep using events to restore pending inline edits or reveals.
        if !self.settings.readonly_from_permissions
            && self.rename_or_create_reveal.is_none()
            && self.render.borrow().name_edit.is_none()
            && events
                .iter()
                .all(|event| matches!(event, FileEvent::Changed(_)))
        {
            return;
        }
        let Some(source) = self.source.clone() else {
            return;
        };
        match source.plan_refresh(events) {
            Refresh::Full => {
                let workspace = self.workspace.clone();
                self.set_workspace(workspace, cx);
            }
            Refresh::Nodes(nodes) if nodes.is_empty() => {}
            Refresh::Nodes(nodes) => {
                self.list.update(cx, |list, cx| {
                    list.widget.update_tree(|tree| {
                        for node in &nodes {
                            let id = node.as_ref().map(|p| ItemId(p.as_str().into()));
                            let items = source.items(node.as_ref());
                            // 节点已被丢弃（父目录同时被刷新或删除）：忽略。
                            let _ = tree.set_children(id.as_ref(), items);
                        }
                    });
                    list.widget.take_events();
                    cx.notify();
                });
            }
        }
        self.restore_name_slots(cx);
        cx.notify();
    }

    /// 定位：展开路径上的目录并选中该文件（紧凑文件夹按路径解析到正确的节点）。
    /// `scroll` 为 false（`explorer.autoReveal = focusNoScroll`）时只选中不滚动。
    /// 目标已是唯一选中项时什么也不做（由树自己打开的文件不会再抖动焦点）。
    pub fn reveal(&mut self, path: &WorkspacePath, scroll: bool, cx: &mut Context<Self>) -> bool {
        let Some(plan) = self.source.as_ref().and_then(|s| s.reveal_plan(path)) else {
            return false;
        };
        let mut pending = None;
        let changed = self.list.update(cx, |list, cx| {
            for id in &plan.expand {
                let _ = list.widget.expand_id(id, true);
            }
            let index = list
                .widget
                .tree_model()
                .and_then(|t| t.index_of(&plan.target))?;
            let same = list.widget.selected_ids().as_ref() == [plan.target.clone()]
                && list.widget.focus() == Some(index);
            if !same {
                list.widget.select_ids(std::slice::from_ref(&plan.target));
                list.widget.set_focus(Some(index));
            }
            if scroll {
                if list.widget.viewport() > 0.0 {
                    list.reveal_focused_row();
                } else {
                    pending = Some(plan.target.clone());
                }
            }
            list.widget.take_events();
            cx.notify();
            Some(!same)
        });
        let Some(changed) = changed else { return false };
        if changed {
            self.segment = None;
        }
        self.sync_segment(cx);
        if pending.is_some() {
            self.pending_reveal = pending;
        }
        cx.notify();
        true
    }

    /// 活动编辑器换了：设置允许且路径没有被 `explorer.autoRevealExclude` 排除时在树中定位。
    pub fn auto_reveal(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
        let mode = self.settings.auto_reveal;
        if mode == AutoReveal::Off || self.settings.auto_reveal_exclude.is_excluded(path.as_str()) {
            return;
        }
        self.reveal(path, mode != AutoReveal::FocusNoScroll, cx);
    }

    /// 一个路径当前的装饰（徽标与颜色）：绘制与测试共用。
    pub fn decoration(
        &self,
        path: &WorkspacePath,
        is_dir: bool,
    ) -> Option<super::decorations::Decoration> {
        decorate(&self.render.borrow().providers, path, is_dir)
    }

    /// 可见行的 (缩进, 标签, 是否展开) —— 测试与调试用。
    pub fn rows(&self, cx: &App) -> Vec<(u32, String, bool)> {
        let list = self.list.read(cx);
        list.widget
            .display_rows(0..list.widget.len())
            .iter()
            .map(|r| (r.depth, r.label.to_string(), r.expanded))
            .collect()
    }

    /// 选中项的 ID（工作区路径）。
    pub fn selected(&self, cx: &App) -> Vec<String> {
        self.list
            .read(cx)
            .widget
            .selected_ids()
            .iter()
            .map(|id| id.0.to_string())
            .collect()
    }

    /// 紧凑文件夹行内当前聚焦的段。
    pub fn focused_segment(&self, cx: &App) -> usize {
        self.focused_row(cx).map_or(0, |row| self.segment_of(&row))
    }

    /// 某行当前聚焦的段（不是记录的那一行时从最后一段开始，与 VS Code 一致）。
    fn segment_of(&self, row: &Row) -> usize {
        let last = Self::segments(row) - 1;
        match &self.segment {
            Some((id, at)) if *id == row.id.0 => (*at).min(last),
            _ => last,
        }
    }

    /// 焦点所在的行。
    pub fn focused_row(&self, cx: &App) -> Option<Row> {
        let list = self.list.read(cx);
        list.widget.focus().and_then(|i| list.widget.row(i))
    }

    /// 聚焦行的路径（紧凑文件夹：当前聚焦段的目录）。
    pub fn focused_path(&self, cx: &App) -> Option<WorkspacePath> {
        let row = self.focused_row(cx)?;
        if is_error_id(&row.id.0) {
            return None;
        }
        if !row.expandable {
            return WorkspacePath::new(&row.id.0).ok();
        }
        let paths = chain_paths(&row.id.0, &row.label);
        let at = self.segment_of(&row).min(paths.len() - 1);
        WorkspacePath::new(&paths[at]).ok()
    }

    fn segments(row: &Row) -> usize {
        if row.expandable {
            row.label.split('/').count()
        } else {
            1
        }
    }

    /// 把当前段写回渲染状态。
    fn sync_segment(&mut self, cx: &mut Context<Self>) {
        let state = self
            .focused_row(cx)
            .map(|row| (row.id.0.clone(), self.segment_of(&row)));
        self.render.borrow_mut().segment = state;
        self.list.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn list_event(&mut self, event: &ListEvent, cx: &mut Context<Self>) {
        match event {
            ListEvent::ContextMenu(ids) => {
                let list = &self.list.read(cx).widget;
                let focus = list.focus();
                let indices = if focus.is_some_and(|index| list.is_selected(index)) {
                    list.selection_indices()
                } else {
                    focus.as_slice()
                };
                let paths = indices
                    .iter()
                    .filter_map(|&index| list.row(index))
                    .filter(|row| {
                        !row.expandable && ids.contains(&row.id) && !is_error_id(&row.id.0)
                    })
                    .filter_map(|row| WorkspacePath::new(&row.id.0).ok())
                    .collect();
                self.open_file_menu(paths, cx);
            }
            ListEvent::Open {
                ids,
                preserve_focus,
                pinned,
                side_by_side,
            } => {
                for id in ids.iter().filter(|id| !is_error_id(&id.0)) {
                    if self.is_deleted_row(id.0.as_ref()) {
                        cx.notify();
                        continue;
                    }
                    if let Ok(path) = WorkspacePath::new(&id.0) {
                        cx.emit(ExplorerEvent::Open {
                            path,
                            preserve_focus: *preserve_focus,
                            pinned: *pinned,
                            side: *side_by_side,
                        });
                    }
                }
            }
            // 焦点换到另一行：紧凑文件夹从最后一段开始（与 VS Code 一致）。
            ListEvent::FocusChanged(_) => {
                self.segment = None;
                self.sync_segment(cx);
            }
            _ => {}
        }
    }

    /// 命令（键位服务分发的 action，或宿主转发）。
    pub fn command(&mut self, id: &str, cx: &mut Context<Self>) {
        match id {
            registry::REFRESH_FILES | registry::DELETE_FILE | registry::MOVE_TO_TRASH => {
                cx.emit(ExplorerEvent::Command(Arc::from(id)));
            }
            registry::SELECT_COMPARE
            | registry::COMPARE_WITH
            | registry::COMPARE_PAIR
            | registry::COMPARE_SAVED
            | registry::COMPARE_HEAD
            | registry::COPY_PATH
            | registry::COPY_RELATIVE_PATH
            | registry::COPY_ACTIVE_PATH
            | registry::REVEAL_PATH
            | registry::REVEAL_ACTIVE_PATH => {
                cx.emit(ExplorerEvent::Command(Arc::from(id)));
            }
            registry::OPEN_AND_PASS_FOCUS => self.open_focused(false, true, false, cx),
            registry::OPEN_TO_SIDE => self.open_focused(false, true, true, cx),
            registry::OPEN_PRESERVE_FOCUS => self.open_focused(true, false, false, cx),
            registry::FIRST_COMPRESSED
            | registry::LAST_COMPRESSED
            | registry::NEXT_COMPRESSED
            | registry::PREVIOUS_COMPRESSED => {
                let Some(row) = self.focused_row(cx) else {
                    return;
                };
                let last = Self::segments(&row) - 1;
                let at = self.segment_of(&row);
                let next = match id {
                    registry::FIRST_COMPRESSED => 0,
                    registry::LAST_COMPRESSED => last,
                    registry::NEXT_COMPRESSED => (at + 1).min(last),
                    _ => at.saturating_sub(1),
                };
                self.segment = Some((row.id.0.clone(), next));
                self.sync_segment(cx);
            }
            _ => {}
        }
    }

    fn open_focused(
        &mut self,
        preserve_focus: bool,
        pinned: bool,
        side: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.focused_row(cx) else {
            return;
        };
        if row.expandable || is_error_id(&row.id.0) || self.is_deleted_row(row.id.0.as_ref()) {
            cx.notify();
            return;
        }
        if let Ok(path) = WorkspacePath::new(&row.id.0) {
            cx.emit(ExplorerEvent::Open {
                path,
                preserve_focus,
                pinned,
                side,
            });
        }
    }

    /// VS Code 上下文键：`filesExplorerFocus` 等（焦点在树内时生效）。
    fn key_context(&self, cx: &App) -> KeyContext {
        let mut k = KeyContext::default();
        k.add("ExplorerView");
        k.add(ck::FILES_EXPLORER_FOCUS);
        k.add(ck::VIEWLET_FOCUS);
        k.add(ck::FOLDERS_VIEW_VISIBLE);
        if !self.render.borrow().cut_paths.is_empty() {
            k.add(ck::RESOURCE_CUT);
        }
        // 单文件夹工作区不显示根行，所以 `explorerResourceIsRoot` 恒为 false（不加入上下文）。
        if let Some(row) = self.focused_row(cx) {
            if row.expandable {
                k.add(ck::RESOURCE_IS_FOLDER);
            }
            let segments = Self::segments(&row);
            if segments > 1 {
                let at = self.segment_of(&row);
                k.add(ck::COMPRESSED_FOCUS);
                if at == 0 {
                    k.add(ck::COMPRESSED_FIRST_FOCUS);
                }
                if at == segments - 1 {
                    k.add(ck::COMPRESSED_LAST_FOCUS);
                }
            }
            let readonly = self
                .focused_path(cx)
                .zip(self.workspace.as_ref())
                .and_then(|(path, ws)| ws.rules(&path).ok())
                .is_some_and(|rules| !rules.read_only.is_empty());
            if readonly {
                k.add(ck::RESOURCE_READONLY);
            } else if cfg!(windows) && self.files_enable_trash && self.focused_path(cx).is_some() {
                k.add(ck::RESOURCE_TRASHABLE);
            }
        }
        k
    }
}

impl Focusable for ExplorerView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.focus_handle(cx)
    }
}

impl Render for ExplorerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(id) = self.pending_reveal.take() {
            let ready = self.list.update(cx, |list, _| {
                let at = list.widget.tree_model().and_then(|t| t.index_of(&id));
                match at {
                    Some(i) if list.widget.viewport() > 0.0 => {
                        list.widget.reveal(i);
                        true
                    }
                    Some(_) => false,
                    None => true,
                }
            });
            if !ready {
                self.pending_reveal = Some(id);
            }
        }
        let context = self.key_context(cx);
        let selected_deleted = self
            .selected(cx)
            .iter()
            .any(|path| self.is_deleted_row(path));
        let deleted_key = if self.worktree_only {
            "explorer.git.deleted"
        } else {
            "explorer.branch.deleted"
        };
        let status = self.branch_summary();
        let local_changes =
            self.worktree_only || !self.render.borrow().worktree.statuses.files.is_empty();
        let label = self.branch_label(if self.worktree_only {
            "explorer.git.allFiles"
        } else {
            "explorer.git.onlyChanges"
        });
        let menu = self.menu(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(context)
            .on_action(cx.listener(|this, action: &ExplorerAction, window, cx| {
                if registry::is_clipboard_command(action.0) {
                    cx.propagate();
                } else if registry::is_name_command(action.0) {
                    this.name_command(action.0, window, cx);
                } else {
                    this.command(action.0, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &crate::code_view::commands::EditUndo, _, cx| {
                    if this.render.borrow().name_edit.is_some() {
                        cx.propagate();
                    } else {
                        cx.emit(ExplorerEvent::Command(Arc::from(
                            registry::UNDO_FILE_OPERATION,
                        )));
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.menu_open && event.keystroke.key == "escape" {
                    this.dismiss_file_menu(cx);
                    cx.stop_propagation();
                } else {
                    this.name_input_key(event, window, cx);
                }
            }))
            .on_drop(cx.listener(|this, _: &gpui::ExternalPaths, _, cx| {
                if !this.auto_open_dropped {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .children(menu)
            .when(local_changes && !self.branch_filter.enabled, |div| {
                div.child(
                    gpui::div()
                        .id("explorer-local-changes")
                        .debug_selector(|| "explorer-local-changes".into())
                        .px(px(8.))
                        .py(px(3.))
                        .text_xs()
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_worktree_only(cx))),
                )
            })
            .children(status.map(|(label, count)| {
                div()
                    .flex()
                    .gap(px(6.))
                    .text_xs()
                    .px(px(8.))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(count.map(|count| div().flex_shrink_0().child(count)))
            }))
            .children(selected_deleted.then(|| {
                div()
                    .text_xs()
                    .px(px(8.))
                    .child(self.branch_label(deleted_key))
            }))
            .child(div().flex_1().min_h_0().child(self.list.clone()))
    }
}
