//! 快速打开与命令面板（#24）在骨架窗口中的装配：浮层、四个前缀、历史、文件列表索引、打开与定位。
//! 打开与定位一律经 #17 的 `OpenDocuments`（`OpenSource::QuickOpen` / `GoToLine` / `Other`）。
use super::*;
use crate::{
    documents::OpenTarget,
    list_widget::{
        options::ListOptions,
        quick_input::{QuickInputService, QuickPickConfig, QuickPickEvent},
        quick_input_view::{QuickInputTextChanged, QuickInputView, QuickInputViewEvent},
    },
    lists::{QuickInput, QuickInputId, QuickInputOptions},
    outline::goto,
    quick_access::{
        commands::{palette_picks, CommandEntry, CommandHistory, PaletteLabels},
        files::{FileIndex, FileLabels, HistorySort, Search, SearchOptions},
        lines::{self, LineState},
        matcher::FuzzyMatcher,
        parse::{self, FileTarget, Mode},
        registry::{self as reg, QuickAccessAction, QuickOpenSettings},
        Picks,
    },
    workspace_symbols::{self, SymbolLabels},
};
use gpui::deferred;
use rove_base::{Line, Position, Utf16Column, Utf8Column};
use rove_buffer::Document;
use rove_lang_cs::query::{CsQueries, WorkspaceSymbol};

/// 最近打开的文件最多记多少个。
const HISTORY_LIMIT: usize = 100;

/// 关闭快速输入框的命令（#18 登记，实际键位由 #14 的键位表决定，默认 Esc）。
const QUICK_HIDE: &str = "quickInput.hide";

/// 窗口里快速打开的状态。
#[derive(Default)]
pub(super) struct QuickAccess {
    pub(super) view: Option<Entity<QuickInputView>>,
    pub(super) id: Option<QuickInputId>,
    /// 工作区文件列表（后台建好后才有）。
    pub(super) index: Option<FileIndex>,
    pub(super) building: bool,
    /// 建索引期间收到的文件事件：(工作区版本, 事件)。
    pub(super) pending_events: Vec<(u64, Arc<[FileEvent]>)>,
    pub(super) search: Search,
    /// 最近打开的文件，最近的在前。
    pub(super) history: Vec<WorkspacePath>,
    pub(super) recorded: Option<WorkspacePath>,
    pub(super) commands: CommandHistory,
    /// 命令面板的候选（每次打开时重新计算）。
    pub(super) entries: Option<Vec<CommandEntry>>,
    pub(super) revision: u64,
    /// `workbench.quickOpen.preserveInput`：上一次的输入。
    pub(super) last_input: String,
    /// 关闭后把焦点还给编辑器 / 运行选中的命令（需要窗口，留到下一帧处理）。
    pub(super) focus_editor: bool,
    /// #22：正在等待行索引的“转到行”——(输入框文本, 上一次显示的进度)。
    /// 回车后快速输入框会自己关掉，等待期间由 [`Workbench::sync_goto_wait`] 把它重新打开，
    /// 这样提示与进度一直可见、Esc 随时可以取消（UX_SPEC §6.2）。
    pub(super) goto_wait: Option<(String, u8)>,
    pub(super) run: Option<Arc<str>>,
    pub(super) seen_focus: bool,
    /// #60：工作区符号搜索（`Ctrl+T` 与 `#` 共用这一份状态）。
    pub(super) symbols: SymbolSearch,
    pub(super) placeholder: &'static str,
    /// 打开时的活动文档（`:` 与 `@` 的目标）。
    pub(super) document: Option<DocumentId>,
    pub(super) matcher: Option<Arc<FuzzyMatcher>>,
    pub(super) subscriptions: Vec<gpui::Subscription>,
    pub(super) pick_events: Option<rove_base::Subscription>,
}

/// #60：工作区符号搜索的状态（`Ctrl+T` 与 `#` 共用）。
#[derive(Default)]
pub(super) struct SymbolSearch {
    /// 已经有结果的查询（trim 过）。
    query: Option<String>,
    results: Arc<[WorkspaceSymbol]>,
    /// 结果来自 L1（语法级）或其他不精确来源：列表顶部加一行说明。
    approximate: bool,
    /// 正在后台跑的查询（同一个查询不重复发起）。
    running: Option<String>,
    /// 查询代次：输入变化后旧结果作废。
    epoch: u64,
    /// 测试替身；`None` 时用 #40 装配的 `CsRouter`。
    queries: Option<Arc<dyn CsQueries>>,
}

impl SymbolSearch {
    fn reset(&mut self) {
        self.query = None;
        self.results = Arc::from([]);
        self.approximate = false;
        self.running = None;
        self.epoch += 1;
    }
}

/// 一次计算的结果。
struct Output {
    picks: Picks,
    placeholder: &'static str,
    /// 列表为空时显示的文字（提示或“没有匹配的结果”）。
    empty: Option<Message>,
    loading: bool,
}

fn msg(key: &str, args: &[(&str, String)]) -> Message {
    Message {
        key: key.into(),
        args: args
            .iter()
            .map(|(k, v)| (Arc::from(*k), Arc::from(v.as_str())))
            .collect(),
    }
}

impl Workbench {
    // ------------------------------------------------------------------ 命令入口

    pub(super) fn quick_access_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            reg::QUICK_OPEN => {
                // 已经打开时再按 `Ctrl+P`：选中下一项（VS Code 的 `quickOpenNavigateNext`）。
                if self.quick_active(cx) {
                    self.quick_navigate_next(window, cx);
                } else {
                    let initial = self.quick_initial();
                    self.show_quick_access(initial, window, cx);
                }
            }
            reg::SHOW_COMMANDS => self.show_quick_access(">".into(), window, cx),
            reg::GOTO_LINE => self.show_quick_access(":".into(), window, cx),
            _ => {}
        }
    }

    fn quick_initial(&self) -> String {
        if QuickOpenSettings::read(&*self.settings).preserve_input {
            self.quick.last_input.clone()
        } else {
            String::new()
        }
    }

    fn quick_active(&self, cx: &App) -> bool {
        self.quick
            .view
            .as_ref()
            .is_some_and(|v| v.read(cx).service.active().is_some())
    }

    fn quick_navigate_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.quick.view.clone() {
            view.update(cx, |q, cx| q.run_command("quickInput.next", window, cx));
        }
    }

    // ------------------------------------------------------------------ 浮层

    /// #27 的状态栏选择器与 #24 的快速打开共用这一个浮层实体。
    pub(super) fn ensure_quick_view(&mut self, cx: &mut Context<Self>) -> Entity<QuickInputView> {
        if let Some(view) = &self.quick.view {
            return view.clone();
        }
        let theme = self.theme.clone();
        let strings: Arc<dyn Strings> = Arc::new(appearance::strings().unwrap());
        let options = ListOptions::read(&*self.settings);
        let view =
            cx.new(|cx| QuickInputView::new(QuickInputService::new(options), theme, strings, cx));
        // 输入变化：同步重算列表（每次按键到列表刷新的路径上没有异步等待）。
        let changed = cx.subscribe(&view, |this, _, event: &QuickInputTextChanged, cx| {
            if this.quick.id == Some(event.id) {
                this.quick.last_input = event.text.to_string();
                // #22：换一个目标行就取消正在进行的等待。
                this.cancel_goto_wait_if_retargeted(&event.text);
                this.quick_refresh(&event.text, cx);
            }
        });
        let closed = cx.subscribe(&view, |this, _, event: &QuickInputViewEvent, cx| {
            let QuickInputViewEvent::Closed(id) = event;
            if this.quick.id == Some(*id) {
                this.quick.id = None;
            }
            // #22：Esc、关闭快速输入框都取消“转到行”的等待（§6.2）。
            this.cancel_pending_goto();
            this.quick.focus_editor = true;
            cx.notify();
        });
        // 接受（含修饰键）经通道回到 UI 线程。
        let (send, receive) = async_channel::unbounded::<QuickPickEvent>();
        let events = view
            .read(cx)
            .service
            .pick_events()
            .subscribe(Arc::new(move |e| {
                let _ = send.try_send(e);
            }));
        cx.spawn(async move |this, cx| {
            while let Ok(event) = receive.recv().await {
                if this.update(cx, |v, cx| v.quick_picked(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        self.quick.subscriptions = vec![changed, closed];
        self.quick.pick_events = Some(events);
        self.quick.view = Some(view.clone());
        if let Some(icons) = cx.try_global::<super::theme_host::AppIcons>() {
            self.update_quick_file_icons(icons.0.clone(), self.theme_service.current().kind(), cx);
        }
        view
    }

    pub(super) fn update_quick_file_icons(
        &self,
        icons: crate::file_icons::FileIcons,
        kind: rove_theme::ThemeKind,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = &self.quick.view {
            let settings = self.settings.clone();
            view.update(cx, |view, cx| {
                view.set_file_icons(icons, kind, settings, cx)
            });
        }
    }

    fn show_quick_access(&mut self, initial: String, window: &mut Window, cx: &mut Context<Self>) {
        // #22：浮层被“转到行的等待”占着时，为别的用途打开它就结束这次等待
        // （`sync_goto_wait` 用同一段文本重开自己那一次，不受影响）。
        if self
            .quick
            .goto_wait
            .as_ref()
            .is_none_or(|(text, _)| *text != initial)
        {
            self.cancel_pending_goto();
        }
        let view = self.ensure_quick_view(cx);
        self.quick.document = self.focused_text().map(|(_, d, _)| d.id);
        self.quick.search.reset();
        self.quick.entries = None;
        self.quick.seen_focus = false;
        let out = self.quick_compute(&initial, cx);
        self.quick.revision += 1;
        let list = out.picks.model(self.quick.revision);
        let placeholder = out.placeholder;
        let result = view.update(cx, |q, cx| {
            q.show(
                QuickInputOptions {
                    placeholder: Message::key(placeholder),
                    initial: initial.as_str().into(),
                    items: Arc::new(list),
                    multi_select: false,
                },
                QuickPickConfig {
                    filter: None,
                    separators: out.picks.separators.clone(),
                    loading_tail: out.loading.then(|| Message::key("quickAccess.loading")),
                    empty: out.empty.clone(),
                    ..Default::default()
                },
                window,
                cx,
            )
        });
        match result {
            Ok(id) => {
                self.quick.id = Some(id);
                self.quick.placeholder = placeholder;
                self.quick.last_input = initial;
                view.update(cx, |q, cx| {
                    let _ = q.service.set_decor(id, out.picks.decor);
                    cx.notify();
                });
            }
            Err(e) => eprintln!("quickAccess: {e}"),
        }
        cx.notify();
    }

    /// 输入变化后刷新列表、分组、高亮与提示。
    fn quick_refresh(&mut self, text: &str, cx: &mut Context<Self>) {
        let (Some(view), Some(id)) = (self.quick.view.clone(), self.quick.id) else {
            return;
        };
        let out = self.quick_compute(text, cx);
        self.quick.revision += 1;
        let list = out.picks.model(self.quick.revision);
        let placeholder = out.placeholder;
        let change_placeholder = self.quick.placeholder != placeholder;
        self.quick.placeholder = placeholder;
        let placeholder_text = change_placeholder.then(|| self.label(placeholder, &[]));
        view.update(cx, |q, cx| {
            let _ = q.service.update(id, Arc::new(list));
            let _ = q.service.set_decor(id, out.picks.decor);
            if let Some(a) = q.service.active_mut() {
                a.list.set_separators(out.picks.separators);
                a.list.set_loading_tail(out.loading);
                a.config.loading_tail = out.loading.then(|| Message::key("quickAccess.loading"));
                a.config.empty = out.empty;
                // 每次输入后焦点回到第一项
                a.list.set_focus(None);
                a.list.focus_first();
            }
            if let Some(text) = placeholder_text {
                q.input().update(cx, |i, _| i.set_placeholder(text));
            }
            cx.notify();
        });
        cx.notify();
    }

    // ------------------------------------------------------------------ 计算

    fn quick_compute(&mut self, text: &str, cx: &mut Context<Self>) -> Output {
        match parse::parse(text) {
            Mode::Files { query, .. } => self.quick_files(query),
            Mode::Commands(filter) => self.quick_commands(filter, cx),
            Mode::Line(rest) => self.quick_line(rest, cx),
            Mode::Symbols(rest) => self.quick_symbols(rest),
            Mode::WorkspaceSymbols(rest) => self.quick_workspace_symbols(rest, cx),
        }
    }

    /// #60：`#` 前缀与 `Ctrl+T` 的候选列表（**同一个实现**）。
    ///
    /// 查询经 #1 的 C# 导航查询接口在后台跑（契约要求所有查询都在后台线程），这一帧先用上一次的
    /// 结果绘制并在列表底部显示“正在加载…”；结果到达后 `quick_refresh_current` 重算。
    /// 顺序一律是查询返回的顺序（#37 的打分与排序），这里不再打分。
    fn quick_workspace_symbols(&mut self, rest: &str, cx: &mut Context<Self>) -> Output {
        let placeholder = "quickAccess.workspaceSymbols.placeholder";
        let query = rest.trim().to_owned();
        if query.is_empty() {
            self.quick.symbols.reset();
            return Output {
                picks: Picks::default(),
                placeholder,
                empty: None,
                loading: false,
            };
        }
        let fresh = self.quick.symbols.query.as_deref() == Some(query.as_str());
        if !fresh && self.quick.symbols.running.as_deref() != Some(query.as_str()) {
            self.start_symbol_search(query, cx);
        }
        let symbols = self.quick.symbols.results.clone();
        let shown = self.quick.symbols.query.clone().unwrap_or_default();
        let approximate = self.quick.symbols.approximate;
        let details: Vec<Arc<str>> = symbols.iter().map(|s| self.symbol_detail(s)).collect();
        let labels = SymbolLabels {
            approximate: approximate.then(|| {
                Arc::from(self.label(self.semantic_hint_key("workspaceSymbols.approximate"), &[]))
            }),
        };
        let matcher = self
            .quick
            .matcher
            .get_or_insert_with(|| Arc::new(FuzzyMatcher::default()))
            .clone();
        let picks = workspace_symbols::picks(&symbols, &details, &shown, matcher.as_ref(), &labels);
        Output {
            picks,
            placeholder,
            empty: Some(Message::key("workspaceSymbols.noResults")),
            loading: !fresh,
        }
    }

    /// 列表项右侧：容器名 + 文件相对路径（模板登记在字符串表里）。
    fn symbol_detail(&self, symbol: &WorkspaceSymbol) -> Arc<str> {
        let path = workspace_symbols::path_of(&symbol.target.resource);
        let text = if symbol.container.is_empty() {
            self.label("workspaceSymbols.detail.path", &[("path", path)])
        } else {
            self.label(
                "workspaceSymbols.detail",
                &[("container", symbol.container.to_string()), ("path", path)],
            )
        };
        Arc::from(text)
    }

    /// 测试替身：换掉工作区符号搜索用的查询服务；`None` 时用 #40 装配的 `CsRouter`。
    pub fn set_workspace_symbol_queries(&mut self, queries: Option<Arc<dyn CsQueries>>) {
        self.quick.symbols.queries = queries;
        self.quick.symbols.reset();
    }

    fn symbol_queries(&self) -> Arc<dyn CsQueries> {
        self.quick
            .symbols
            .queries
            .clone()
            .unwrap_or_else(|| self.cs_router().clone() as Arc<dyn CsQueries>)
    }

    fn start_symbol_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.quick.symbols.epoch += 1;
        let epoch = self.quick.symbols.epoch;
        self.quick.symbols.running = Some(query.clone());
        let queries = self.symbol_queries();
        let task = cx.background_executor().spawn({
            let query = query.clone();
            async move { queries.workspace_symbols(&query, &Cancellation::default()) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.quick.symbols.epoch != epoch {
                    return;
                }
                v.quick.symbols.running = None;
                // 工作区里没有 C# 代码、索引还没建好或查询不支持：空结果，不报错。
                let (results, approximate) = match result {
                    Ok(r) => (r.value, workspace_symbols::is_approximate(r.precision)),
                    Err(_) => (Arc::from([]), false),
                };
                v.quick.symbols.query = Some(query);
                v.quick.symbols.results = results;
                v.quick.symbols.approximate = approximate;
                v.quick_refresh_current(cx);
            });
        })
        .detach();
    }

    /// `Ctrl+T`（`workbench.action.showAllSymbols`）：把快速打开的输入预置成 `#`。
    /// **两个入口因此是同一份数据、同一套排序、同一个实现**（VS Code 里也是同一个 provider）。
    pub(super) fn workspace_symbols_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == crate::workspace_symbols::SHOW_ALL_SYMBOLS {
            self.show_quick_access(crate::workspace_symbols::PREFIX.into(), window, cx);
        }
    }

    fn quick_files(&mut self, query: &str) -> Output {
        let settings = QuickOpenSettings::read(&*self.settings);
        // 工作区还在扫描（或文件列表还在建）：先可用，列表底部显示“正在加载文件列表…”
        let loading = match &self.quick.index {
            Some(index) => !index.complete,
            None => !self.scan_failed && self.has_folder,
        };
        let picks = match &self.quick.index {
            Some(index) => {
                let history = self.quick.history.clone();
                let results = self.quick.search.run(
                    index,
                    query,
                    &history,
                    SearchOptions {
                        include_history: settings.include_history,
                        history_sort: if settings.history_sort_recency {
                            HistorySort::Recency
                        } else {
                            HistorySort::Default
                        },
                    },
                );
                let labels = FileLabels {
                    recent: self.label("quickAccess.group.recent", &[]).into(),
                    files: self.label("quickAccess.group.files", &[]).into(),
                };
                results.picks(index, &labels)
            }
            None => Picks::default(),
        };
        Output {
            picks,
            placeholder: "quickAccess.files.placeholder",
            empty: None,
            loading,
        }
    }

    fn command_entries(&self, cx: &App) -> Vec<CommandEntry> {
        let mut entries = Vec::new();
        for (id, command) in self.commands.registry().entries() {
            if reg::hidden_in_palette(id)
                || !self.follow_command_visible(id)
                || !crate::keys::is_implemented(id, cx)
            {
                continue;
            }
            let title = Message::key(command.title_key.clone());
            let Ok(mut label) = self.strings.text(&title) else {
                continue;
            };
            if let Some(category) = &command.category_key {
                if let Ok(category) = self.strings.text(&Message::key(category.clone())) {
                    label = format!("{category}: {label}");
                }
            }
            entries.push(CommandEntry {
                id: id.into(),
                label: label.into(),
                // 实际生效的键位（含用户在共用 keybindings.json 里的覆盖）
                keybinding: crate::keys::key_label(id, cx).map(Into::into),
            });
        }
        entries
    }

    fn quick_commands(&mut self, filter: &str, cx: &App) -> Output {
        // 命令列表与键位在一次打开期间不变：第一次需要时算好。
        if self.quick.entries.is_none() {
            self.quick.entries = Some(self.command_entries(cx));
        }
        let entries = self.quick.entries.clone().unwrap_or_default();
        let labels = PaletteLabels {
            recent: self.label("quickAccess.group.recentCommands", &[]).into(),
            other: self.label("quickAccess.group.otherCommands", &[]).into(),
        };
        Output {
            picks: palette_picks(&entries, &self.quick.commands, filter, &labels),
            placeholder: "quickAccess.commands.placeholder",
            empty: None,
            loading: false,
        }
    }

    /// 转到行/列：活动文本编辑器的文档。
    fn quick_line(&mut self, rest: &str, cx: &App) -> Output {
        let placeholder = "quickAccess.line.placeholder";
        // #22：正在等待行索引时，输入框里显示的就是等待提示、进度与取消办法（§3.2、§6.2）。
        if let Some((line, percent)) = self.pending_goto() {
            return self.goto_wait_output(line, percent, placeholder, cx);
        }
        let Some((_, document, cursor)) = self.focused_text() else {
            return Output {
                picks: Picks::default(),
                placeholder,
                empty: Some(Message::key("quickAccess.line.noEditor")),
                loading: false,
            };
        };
        let count = document.text.lines();
        let known = count.known.max(1);
        match line_state(rest, &count) {
            LineState::Go { line, column } => {
                let (key, args) = match column {
                    Some(c) => (
                        "quickAccess.line.goto",
                        vec![("line", line.to_string()), ("column", c.to_string())],
                    ),
                    None => (
                        "quickAccess.line.gotoLine",
                        vec![("line", line.to_string())],
                    ),
                };
                let mut label = self.label(key, &args);
                if !count.complete && line > known {
                    // #22：等待提示带进度；等待中时 Esc / 关闭快速输入框即取消。
                    let percent = crate::large_file::progress::IndexProgress::of(&count)
                        .percent()
                        .to_string();
                    label = format!(
                        "{label} {}",
                        self.label(
                            crate::large_file::goto::WAIT_HINT_KEY,
                            &[("percent", percent)]
                        )
                    );
                }
                let mut picks = Picks::default();
                picks.push(
                    crate::lists::Row {
                        id: crate::lists::ItemId("goto".into()),
                        label: label.into(),
                        detail: None,
                        depth: 0,
                        expandable: false,
                        expanded: false,
                        disabled: false,
                    },
                    Default::default(),
                );
                Output {
                    picks,
                    placeholder,
                    empty: None,
                    loading: false,
                }
            }
            LineState::Prompt => Output {
                picks: Picks::default(),
                placeholder,
                empty: Some(msg(
                    "quickAccess.line.prompt",
                    &[
                        ("line", (cursor.line.0 + 1).to_string()),
                        ("column", (cursor.column.0 + 1).to_string()),
                        ("max", known.to_string()),
                    ],
                )),
                loading: false,
            },
        }
    }

    /// `@`：活动编辑器的符号，与“转到文件中的符号”共用候选与排序（#26 的 `goto::symbol_picks`）。
    fn quick_symbols(&mut self, rest: &str) -> Output {
        let placeholder = "quickAccess.symbols.placeholder";
        let unavailable = |placeholder| Output {
            picks: Picks::default(),
            placeholder,
            empty: Some(Message::key("quickAccess.symbols.unavailable")),
            loading: false,
        };
        let Some((_, document, _)) = self.focused_text() else {
            return unavailable(placeholder);
        };
        let Some(symbols) = self.outline.cached(document.id).cloned() else {
            return unavailable(placeholder);
        };
        if symbols.is_empty() {
            return unavailable(placeholder);
        }
        let matcher = self
            .quick
            .matcher
            .get_or_insert_with(|| Arc::new(FuzzyMatcher::default()))
            .clone();
        let label = |id| {
            symbols
                .node(id)
                .map(|n| (self.outline.label)(&n.symbol))
                .unwrap_or_default()
        };
        let found = goto::symbol_picks(&symbols, rest, matcher.as_ref(), &label);
        let mut picks = Picks::default();
        let mut groups = found.groups.iter().peekable();
        for (i, p) in found.items.iter().enumerate() {
            if let Some((start, kind, count)) = groups.peek().copied() {
                if *start == i {
                    let kind_label = self.label(&format!("symbolKind.{kind}"), &[]);
                    let text = self.label(
                        "gotoSymbol.group",
                        &[("kind", kind_label), ("count", count.to_string())],
                    );
                    picks.separators.push((i, Some(Arc::from(text))));
                    groups.next();
                }
            }
            picks.push(
                crate::lists::Row {
                    id: crate::lists::ItemId(p.key.clone()),
                    label: p.label.clone(),
                    detail: p.container.clone(),
                    depth: 0,
                    expandable: false,
                    expanded: false,
                    disabled: false,
                },
                crate::list_widget::quick_input::RowDecor {
                    label_highlights: p.highlights.clone(),
                    ..Default::default()
                },
            );
        }
        Output {
            picks,
            placeholder,
            empty: Some(Message::key("gotoSymbol.noResults")),
            loading: false,
        }
    }

    // ------------------------------------------------------------------ 接受

    fn quick_picked(&mut self, event: QuickPickEvent, cx: &mut Context<Self>) {
        // #27：状态栏条目的选择器用同一个浮层，先让它认领自己的那一次“接受”。
        if self.status_picked(&event, cx) {
            return;
        }
        let QuickPickEvent::Accepted {
            id,
            items,
            text,
            in_background,
            modifiers,
        } = event
        else {
            return;
        };
        if self.quick.id.is_some_and(|active| active != id) && !in_background {
            return;
        }
        let beside = modifiers.ctrl;
        let item = items.first().map(|i| i.0.clone());
        match parse::parse(&text) {
            Mode::Files { target, .. } => {
                if let Some(path) = item.and_then(|p| WorkspacePath::new(&p).ok()) {
                    self.quick_open_file(path, target, beside, cx);
                }
            }
            Mode::Commands(_) => {
                if let Some(command) = item {
                    self.quick.commands.record(&command);
                    self.quick.run = Some(command);
                }
            }
            Mode::Line(rest) => {
                if item.is_some() {
                    self.quick_goto_line(rest, cx);
                }
            }
            Mode::Symbols(_) => {
                if let (Some(key), Some(document)) = (item, self.quick.document) {
                    let target = if beside {
                        OpenTarget::Beside
                    } else {
                        OpenTarget::Active
                    };
                    self.reveal_key(document, &key, false, OpenSource::Other, target, cx);
                }
            }
            Mode::WorkspaceSymbols(_) => {
                if let Some(symbol) = item
                    .and_then(|id| workspace_symbols::index_of(&id))
                    .and_then(|i| self.quick.symbols.results.get(i).cloned())
                {
                    self.quick_open_symbol(&symbol, beside, cx);
                }
            }
        }
        // #22：转到行进入等待时输入框下一帧还要重新打开，焦点不回编辑器。
        if self.quick.goto_wait.is_none() {
            self.quick.focus_editor = true;
        }
        cx.notify();
    }

    /// #60：选中一个工作区符号 → 经 #17 的打开文档服务打开并定位（带选区，所以 `.md` 也打开源码）。
    fn quick_open_symbol(
        &mut self,
        symbol: &WorkspaceSymbol,
        beside: bool,
        cx: &mut Context<Self>,
    ) {
        if let Resource::Workspace(path) = &symbol.target.resource {
            self.record_history(path);
        }
        let options = OpenOptions {
            source: OpenSource::QuickOpen,
            target: if beside {
                OpenTarget::Beside
            } else {
                OpenTarget::Active
            },
            selection: Some(symbol.target.selection.clone()),
            ..OpenOptions::default()
        };
        if let Err(e) = self.open_documents().open(
            symbol.target.resource.clone(),
            options,
            Cancellation::default(),
        ) {
            eprintln!("workspaceSymbols: {e}");
        }
        cx.notify();
    }

    fn quick_open_file(
        &mut self,
        path: WorkspacePath,
        target: Option<FileTarget>,
        beside: bool,
        cx: &mut Context<Self>,
    ) {
        self.record_history(&path);
        let location = target.filter(|t| t.line > 0).map(|t| Position {
            line: Line(u64::from(t.line) - 1),
            column: Utf8Column(u64::from(t.column.saturating_sub(1))),
        });
        let options = OpenOptions {
            source: OpenSource::QuickOpen,
            target: if beside {
                OpenTarget::Beside
            } else {
                OpenTarget::Active
            },
            preserve_focus: false,
            location,
            ..Default::default()
        };
        if let Err(e) =
            self.open_documents()
                .open(Resource::Workspace(path), options, Cancellation::default())
        {
            eprintln!("quickOpen: {e}");
        }
        cx.notify();
    }

    fn quick_goto_line(&mut self, rest: &str, cx: &mut Context<Self>) {
        let Some((group, document, _)) = self.focused_text() else {
            return;
        };
        let LineState::Go { line, column } = line_state(rest, &document.text.lines()) else {
            return;
        };
        // #22：目标行尚未索引时进入等待（输入框里提示“正在建立行索引，完成后跳转”，Esc 取消），
        // 索引到达后由 `large_file_host` 自动跳转。
        if !self.goto_line_or_wait(&document, line, cx) {
            // 回车已经把输入框关掉了：记下输入文本，下一帧由 `sync_goto_wait` 重新打开。
            self.quick.goto_wait = Some((format!(":{}", rest.trim()), 0));
            cx.notify();
            return;
        }
        let line0 = Line(line - 1);
        let column = column.map_or(Utf8Column(0), |c| line_column(&document, line0, c));
        let Some(resource) = self
            .editor
            .groups
            .get(&group)
            .and_then(|g| g.current())
            .map(|t| t.resource.clone())
        else {
            return;
        };
        let options = OpenOptions {
            source: OpenSource::GoToLine,
            preserve_focus: false,
            location: Some(Position {
                line: line0,
                column,
            }),
            ..Default::default()
        };
        if let Err(e) = self
            .open_documents()
            .open(resource, options, Cancellation::default())
        {
            eprintln!("gotoLine: {e}");
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ #22 转到行的等待

    /// 等待行索引时输入框里的内容：目标行 + 进度 + “按 Esc 取消等待”。
    fn goto_wait_output(
        &self,
        line: u64,
        percent: u8,
        placeholder: &'static str,
        cx: &App,
    ) -> Output {
        use crate::large_file::goto;
        let target = self.label("quickAccess.line.gotoLine", &[("line", line.to_string())]);
        let waiting = self.label(goto::WAIT_HINT_KEY, &[("percent", percent.to_string())]);
        // 取消的键位取自键位登记（默认 Esc），不写死。
        let key = crate::keys::key_label(QUICK_HIDE, cx).unwrap_or_else(|| "Escape".to_string());
        let detail = self.label(goto::CANCEL_HINT_KEY, &[("key", key)]);
        let mut picks = Picks::default();
        picks.push(
            crate::lists::Row {
                id: crate::lists::ItemId("goto".into()),
                label: format!("{target} {waiting}").into(),
                detail: Some(detail.into()),
                depth: 0,
                expandable: false,
                expanded: false,
                disabled: false,
            },
            Default::default(),
        );
        Output {
            picks,
            placeholder,
            empty: None,
            loading: false,
        }
    }

    /// 输入换成了别的目标行（或不再是“转到行”模式）：取消等待（`ARCHITECTURE` §39）。
    fn cancel_goto_wait_if_retargeted(&mut self, text: &str) {
        let Some((line, _)) = self.pending_goto() else {
            return;
        };
        let same = match parse::parse(text) {
            Mode::Line(rest) => self.focused_text().is_some_and(|(_, document, _)| {
                matches!(
                    line_state(rest, &document.text.lines()),
                    LineState::Go { line: target, .. } if target == line
                )
            }),
            _ => false,
        };
        if !same {
            self.cancel_pending_goto();
        }
    }

    /// 每帧调用：等待期间让快速输入框一直开着（提示 + 进度 + Esc 取消），等待结束后关掉。
    fn sync_goto_wait(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((line, percent)) = self.pending_goto() else {
            // 等待结束（跳转完成、取消或超时）：收起为等待而开着的输入框。
            if self.quick.goto_wait.take().is_some() && self.quick.id.is_some() {
                if let Some(view) = self.quick.view.clone() {
                    view.update(cx, |q, cx| q.run_command(QUICK_HIDE, window, cx));
                }
            }
            return;
        };
        let previous = self.quick.goto_wait.take();
        let text = previous
            .as_ref()
            .map_or_else(|| format!(":{line}"), |(text, _)| text.clone());
        let shown = previous.map(|(_, percent)| percent);
        self.quick.goto_wait = Some((text.clone(), percent));
        if !self.quick_active(cx) {
            // 回车把输入框关掉了：重新打开，等待在界面上一直可见、随时可以取消。
            self.quick.focus_editor = false;
            self.show_quick_access(text, window, cx);
        } else if shown != Some(percent) {
            // 索引推进：只刷新进度文案。
            self.quick_refresh(&text, cx);
        }
    }

    // ------------------------------------------------------------------ 历史

    fn record_history(&mut self, path: &WorkspacePath) {
        let history = &mut self.quick.history;
        history.retain(|p| p != path);
        history.insert(0, path.clone());
        history.truncate(HISTORY_LIMIT);
    }

    // ------------------------------------------------------------------ 每帧

    /// 每帧调用：记录活动文件、失去焦点时关闭、关闭后还焦点或运行命令。
    pub(super) fn sync_quick_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 活动编辑器进入“最近打开”
        let active = self
            .editor
            .groups
            .get(&self.editor.focused)
            .and_then(|g| g.current())
            .and_then(|t| match &t.resource {
                Resource::Workspace(p) => Some(p.clone()),
                _ => None,
            });
        if self.quick.recorded != active {
            if let Some(path) = &active {
                self.record_history(path);
            }
            self.quick.recorded = active;
        }

        // `workbench.quickOpen.closeOnFocusLost`
        if let (Some(view), true) = (self.quick.view.clone(), self.quick.id.is_some()) {
            let focused = {
                let v = view.read(cx);
                v.focus_handle(cx).contains_focused(window, cx)
                    || v.input().focus_handle(cx).contains_focused(window, cx)
            };
            if focused {
                self.quick.seen_focus = true;
            } else if self.quick.seen_focus
                && QuickOpenSettings::read(&*self.settings).close_on_focus_lost
            {
                view.update(cx, |q, cx| q.run_command(QUICK_HIDE, window, cx));
            }
        }

        if std::mem::take(&mut self.quick.focus_editor) {
            self.quick_focus_editor(window, cx);
        }
        // #22：等待行索引期间输入框一直开着（提示 + 进度 + Esc 取消）。放在还焦点之后，
        // 免得刚打开的输入框被同一帧的“关闭后还焦点”抢走焦点。
        self.sync_goto_wait(window, cx);
        if let Some(command) = self.quick.run.take() {
            self.quick_focus_editor(window, cx);
            let action = crate::keys::action_for(&command).unwrap_or_else(|| {
                Box::new(crate::keys::RunCommand {
                    id: SharedString::from(command.to_string()),
                    args: Value::Null,
                })
            });
            window.dispatch_action(action, cx);
        }
    }

    /// 浮层关闭后把焦点还给编辑器。没有打开文本编辑器时代码视图不会绘制，它的焦点句柄不在绘制树里
    /// （按键与 action 都找不到路径），这时回到编辑器区域本身。
    fn quick_focus_editor(&self, window: &mut Window, cx: &App) {
        if self.focused_text().is_some() {
            self.focus_group_code(self.editor.focused, window, cx);
        } else {
            window.focus(&self.focus);
        }
    }

    /// 快速输入浮层（标题栏下方居中）。
    pub(super) fn quick_overlay(&self, cx: &App) -> Option<AnyElement> {
        let view = self.quick.view.as_ref()?;
        view.read(cx).service.active()?;
        Some(
            deferred(
                div()
                    .absolute()
                    .top(px(40.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w(px(crate::list_widget::quick_input_view::WIDTH))
                            .occlude()
                            .child(view.clone())
                            .child(crate::markdown::occlusion_marker()),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(super) fn quick_action_handler(
        &mut self,
        action: &QuickAccessAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_access_command(action.0, window, cx);
    }

    // ------------------------------------------------------------------ 工作区文件列表

    /// 工作区就绪（或需要重新扫描）：后台建文件索引。
    pub(super) fn quick_workspace_ready(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        self.quick.building = true;
        let task = cx
            .background_executor()
            .spawn(async move { FileIndex::from_workspace(&*workspace) });
        cx.spawn(async move |this, cx| {
            let index = task.await;
            let _ = this.update(cx, |v, cx| v.quick_index_ready(index, cx));
        })
        .detach();
    }

    fn quick_index_ready(&mut self, mut index: FileIndex, cx: &mut Context<Self>) {
        self.quick.building = false;
        let pending = std::mem::take(&mut self.quick.pending_events);
        let mut rescan = false;
        for (revision, events) in pending {
            if revision > index.revision {
                rescan |= index.apply(&events);
            }
        }
        self.quick.index = Some(index);
        self.quick.search.reset();
        if rescan {
            self.quick_workspace_ready(cx);
        }
        self.quick_refresh_current(cx);
    }

    /// 工作区文件事件（文件增删改名）。
    pub(super) fn quick_files_changed(
        &mut self,
        batches: Vec<(u64, Arc<[FileEvent]>)>,
        cx: &mut Context<Self>,
    ) {
        let mut rescan = false;
        for (revision, events) in batches {
            if self.quick.building {
                self.quick.pending_events.push((revision, events));
            } else if let Some(index) = &mut self.quick.index {
                if revision > index.revision {
                    rescan |= index.apply(&events);
                    index.revision = revision;
                }
            }
        }
        if rescan {
            self.quick_workspace_ready(cx);
        } else {
            self.quick_refresh_current(cx);
        }
    }

    /// 浮层打开时按当前输入重新计算（文件列表变了）。
    fn quick_refresh_current(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.quick.view.clone() else {
            return;
        };
        let text = view.read(cx).service.active().map(|a| a.text.clone());
        if let Some(text) = text {
            self.quick.search.reset();
            self.quick_refresh(&text, cx);
        }
    }
}

/// `lines::state`：未建完行索引时，超出已知行数的行号照样接受（打开服务会等索引）。
fn line_state(rest: &str, count: &rove_buffer::LineCount) -> LineState {
    let state = lines::state(rest, count.known.max(1));
    if count.complete {
        return state;
    }
    match state {
        LineState::Prompt => {
            // 行号超出已知范围：按正数接受
            let first = rest
                .split([',', ':', '#'])
                .next()
                .and_then(|p| p.trim().parse::<u64>().ok())
                .filter(|n| *n > count.known);
            match first {
                Some(line) => LineState::Go {
                    line,
                    column: rest
                        .split([',', ':', '#'])
                        .nth(1)
                        .and_then(|p| p.trim().parse::<u64>().ok())
                        .filter(|c| *c > 0),
                },
                None => LineState::Prompt,
            }
        }
        go => go,
    }
}

/// VS Code 的列按 UTF-16 码元数，转成这一行的 UTF-8 字节列；越界时落在行尾。
fn line_column(document: &Document, line: Line, column: u64) -> Utf8Column {
    let column = column.saturating_sub(1);
    if let Ok(c) = document.text.utf16_to_utf8(line, Utf16Column(column)) {
        return c;
    }
    match document.text.line_range(line) {
        Ok(range) => {
            let start = range.start().0;
            Utf8Column(range.end().0.saturating_sub(start))
        }
        Err(_) => Utf8Column(0),
    }
}
