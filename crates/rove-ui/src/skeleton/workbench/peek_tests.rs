//! #41 入口集成测试（真实 GPUI 窗口，通过键位和鼠标驱动）：`Shift+F12` / `Alt+F12` / `Ctrl+Shift+F12`
//! 三个入口；分组与计数、展开规则（100 / 101）；`↑↓`、`Enter`、`Ctrl+Enter`、`F4` / `Shift+F4`、
//! `Ctrl+K F2`、`Esc` 与 `editor.stablePeek`；`editor.peekWidgetDefaultFocus`；嵌套速览逐层返回；
//! 近似标记；外部符号的保底片段与注册提供方；空结果与实现不可用的光标处提示；`.md` 打开源码；
//! 加载提示；反复开关释放结果与预览。
//!
//! 运行：`cargo test -p rove-ui peek_`。查询数据来自替身（[`Fake`]），C# 文件是真实的临时工作区文件。
use super::*;
use crate::documents::OpenOptions;
use crate::lists::ItemId;
use crate::peek::{model::Node, ExternalSnippet, ExternalSnippetProvider, PeekQueries, PeekWidget};
use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext,
    VisualTestContext,
};
use rove_base::{Position, Span, Utf8Column};
use rove_config::{SettingsOptions, SettingsService};
use rove_lang_cs::query::{Hover, NavigationKind, Precision, QueryPoint, QueryResult, Target};
use rove_lang_cs::router::{RoutedTarget, TargetRole};
use std::sync::Mutex;

const PLAYER: &str =
    "class Player\n{\n    public void Move() { }\n    void Update() { Move(); Move(); }\n}\n";
const ENEMY: &str =
    "class Enemy\n{\n    void Chase(Player p)\n    {\n        p.Move();\n    }\n}\n";
const NOTES: &str = "# Notes\n\nCall `Move` every frame.\n";

fn pos(line: u64, column: u64) -> Position {
    Position {
        line: Line(line),
        column: Utf8Column(column),
    }
}

fn routed(path: &str, line: u64, col: u64, len: u64, precision: Precision) -> RoutedTarget {
    let range = Span::new(pos(line, col), pos(line, col + len)).unwrap();
    RoutedTarget {
        target: Target {
            resource: if path.starts_with("rove-cs-metadata:") {
                Resource::Virtual(path.into())
            } else {
                Resource::Workspace(WorkspacePath::new(path).unwrap())
            },
            range: range.clone(),
            selection: range,
        },
        precision,
        reason: None,
        role: TargetRole::Reference,
    }
}

/// 查询替身：按种类返回固定结果，记录收到的查询点。
#[derive(Default)]
struct Fake {
    references: Vec<RoutedTarget>,
    definitions: Vec<RoutedTarget>,
    implementations: Vec<RoutedTarget>,
    hover: Option<Hover>,
    implementations_available: bool,
    /// 模拟“查询迟迟没有结果”：返回 `Cancelled`，窗口停在加载状态。
    never_finish: bool,
    points: Mutex<Vec<(NavigationKind, QueryPoint)>>,
}

impl PeekQueries for Fake {
    fn navigate(
        &self,
        kind: NavigationKind,
        point: &QueryPoint,
        _: &Cancellation,
    ) -> CoreResult<QueryResult<Arc<[RoutedTarget]>>> {
        self.points.lock().unwrap().push((kind, point.clone()));
        if self.never_finish {
            return Err(Error::Cancelled);
        }
        let value: Arc<[RoutedTarget]> = match kind {
            NavigationKind::References => self.references.clone().into(),
            NavigationKind::Definition => self.definitions.clone().into(),
            NavigationKind::Implementations => self.implementations.clone().into(),
            _ => Arc::from([]),
        };
        let precision = if value.iter().all(|t| t.precision == Precision::Exact) {
            Precision::Exact
        } else {
            Precision::Approximate
        };
        Ok(QueryResult {
            value,
            precision,
            reason: None,
            version: Some(point.version),
            index_generation: 1,
        })
    }
    fn hover(
        &self,
        point: &QueryPoint,
        _: &Cancellation,
    ) -> CoreResult<QueryResult<Option<Hover>>> {
        Ok(QueryResult {
            value: self.hover.clone(),
            precision: Precision::Exact,
            reason: None,
            version: Some(point.version),
            index_generation: 1,
        })
    }
    fn availability(&self, kind: crate::peek::PeekKind) -> crate::peek::Availability {
        if kind == crate::peek::PeekKind::Implementation && !self.implementations_available {
            crate::peek::Availability::Unavailable
        } else {
            crate::peek::Availability::Available
        }
    }
}

/// `Move` 的三处引用：Player.cs 的声明与两次调用、Enemy.cs 的一次调用。
fn move_references() -> Vec<RoutedTarget> {
    vec![
        routed("Assets/Enemy.cs", 4, 10, 4, Precision::Exact),
        routed("Assets/Player.cs", 2, 16, 4, Precision::Exact),
        routed("Assets/Player.cs", 3, 20, 4, Precision::Exact),
        routed("Assets/Player.cs", 3, 28, 4, Precision::Exact),
    ]
}

struct Fixture {
    user: tempfile::TempDir,
    folder: tempfile::TempDir,
    service: Arc<SettingsService>,
}

impl Fixture {
    fn new(settings_json: &str) -> Self {
        let user = tempfile::tempdir().unwrap();
        // 测试不启动 C# 索引进程。
        let json = if settings_json.trim() == "{}" {
            "{ \"rove.index.enabled\": false }".to_string()
        } else {
            settings_json.replacen('{', "{ \"rove.index.enabled\": false,", 1)
        };
        std::fs::write(user.path().join("settings.json"), json).unwrap();
        let mut options = SettingsOptions::new(user.path(), user.path().join("backup"));
        options.watch = None;
        let service = Arc::new(SettingsService::open(
            options,
            crate::app_settings::registry().unwrap(),
        ));
        let folder = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("Assets/Player.cs", PLAYER),
            ("Assets/Enemy.cs", ENEMY),
            ("Docs/notes.md", NOTES),
        ] {
            let full = folder.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        Self {
            user,
            folder,
            service,
        }
    }

    fn file(&self, path: &str, text: &str) {
        let full = self.folder.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    fn open<'a>(
        &self,
        fake: Fake,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workbench>, &'a mut VisualTestContext, Arc<Fake>) {
        let root: PathBuf = self.folder.path().into();
        let settings: Arc<dyn Settings> = self.service.clone();
        let fake = Arc::new(fake);
        let queries: Arc<dyn PeekQueries> = fake.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v = Workbench::with_settings(
                root,
                Instant::now(),
                LayoutStore::disabled(),
                settings,
                cx,
            )
            .unwrap();
            v.set_peek_queries(Some(queries));
            v
        });
        cx.run_until_parked();
        open_file(&view, "Assets/Player.cs", cx);
        (view, cx, fake)
    }

    fn change(&self, settings_json: &str, cx: &mut VisualTestContext) {
        let json = settings_json.replacen('{', "{ \"rove.index.enabled\": false,", 1);
        std::fs::write(self.user.path().join("settings.json"), json).unwrap();
        self.service.reload();
        cx.run_until_parked();
    }
}

fn refresh(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
        cx.run_until_parked();
    }
}

fn open_file(view: &Entity<Workbench>, path: &str, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                Resource::Workspace(WorkspacePath::new(path).unwrap()),
                OpenOptions::default(),
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    cx.run_until_parked();
    refresh(cx);
    focus_code(view, cx);
}

fn focus_code(view: &Entity<Workbench>, cx: &mut VisualTestContext) {
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    refresh(cx);
}

fn caret(view: &Entity<Workbench>, at: Position, cx: &mut VisualTestContext) {
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.update(cx, |c, cx| {
        c.set_selection(code_view::Selection::caret(at), None, cx)
    });
    refresh(cx);
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
    refresh(cx);
}

fn peek(view: &Entity<Workbench>, cx: &VisualTestContext) -> Option<Entity<PeekWidget>> {
    view.read_with(cx, |v, _| v.peek_widget(v.editor.focused, false))
}

fn widget(view: &Entity<Workbench>, cx: &VisualTestContext) -> Entity<PeekWidget> {
    peek(view, cx).expect("速览窗口应已打开")
}

fn cursor_hint(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| {
        let hint = v.shell.feedback.cursor_hint()?;
        let args: Vec<(String, String)> = hint
            .message
            .args
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let args: Vec<(&str, String)> = args.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        Some(v.label(&hint.message.key, &args))
    })
}

/// 当前焦点路径上的上下文键（与键位服务求值 when 的方式相同）。
fn context_has(key: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let stack = window.context_stack();
        let keys = crate::keys::keys(cx);
        let ctx = crate::keys::FocusContext {
            stack: &stack,
            base: keys.context.as_ref(),
        };
        rove_commands::ContextKeys::get(&ctx, key)
            .is_some_and(|v| !matches!(v, Value::Bool(false) | Value::Null))
    })
}

fn active_tab(view: &Entity<Workbench>, cx: &VisualTestContext) -> (String, Option<TextRange>) {
    view.read_with(cx, |v, _| {
        let tab = v.editor.active().current().unwrap();
        let path = match &tab.resource {
            Resource::Workspace(p) => p.as_str().to_string(),
            other => format!("{other:?}"),
        };
        (path, tab.view.selection.clone())
    })
}

fn list_focused(w: &Entity<PeekWidget>, cx: &mut VisualTestContext) -> bool {
    let list = w.read_with(cx, |w, _| w.list().cloned()).expect("结果树");
    cx.update(|window, cx| list.focus_handle(cx).contains_focused(window, cx))
}

fn preview_focused(w: &Entity<PeekWidget>, cx: &mut VisualTestContext) -> bool {
    let preview = w.read_with(cx, |w, _| w.preview().clone());
    cx.update(|window, cx| preview.focus_handle(cx).contains_focused(window, cx))
}

fn preview_point(
    widget: &Entity<PeekWidget>,
    position: Position,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    let preview = widget.read_with(cx, |w, _| w.preview().clone());
    preview.update(cx, |code, _| {
        let mut point = code.point_for_position(position).expect("预览位置在视口内");
        point.y += gpui::px(code.line_height() / 2.0);
        point
    })
}

fn double_click_preview(widget: &Entity<PeekWidget>, at: Position, cx: &mut VisualTestContext) {
    let position = preview_point(widget, at, cx);
    let button = MouseButton::Left;
    let modifiers = Modifiers::none();
    cx.simulate_click(position, modifiers);
    cx.simulate_event(MouseDownEvent {
        position,
        button,
        modifiers,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        button,
        modifiers,
        click_count: 2,
    });
    refresh(cx);
}

#[gpui::test]
fn peek_preview_double_click_opens_the_clicked_reference(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(2));

    let start = preview_point(&w, pos(3, 20), cx);
    let end = preview_point(&w, pos(3, 24), cx);
    let modifiers = Modifiers::none();
    cx.simulate_click(start, modifiers);
    assert!(peek(&view, cx).is_some());
    assert!(preview_focused(&w, cx));

    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
    press("ctrl-c", cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("Move"));

    // 右侧仍选中第一个 Move，左侧双击同文件的第二个 Move。
    double_click_preview(&w, pos(3, 30), cx);
    assert!(peek(&view, cx).is_none());
    assert_eq!(
        active_tab(&view, cx),
        (
            "Assets/Player.cs".to_string(),
            Some(Span::new(pos(3, 28), pos(3, 32)).unwrap())
        )
    );

    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(3));
    // 切换右侧选中项到另一个文件，再双击更新后的左侧预览。
    press("up up up up", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    double_click_preview(&w, pos(4, 12), cx);
    assert!(peek(&view, cx).is_none());
    assert_eq!(
        active_tab(&view, cx),
        (
            "Assets/Enemy.cs".to_string(),
            Some(Span::new(pos(4, 10), pos(4, 14)).unwrap())
        )
    );
}

#[gpui::test]
fn peek_csharp_reference_matches_editor_semantic_colors(cx: &mut TestAppContext) {
    use rove_lang_cs::router::{
        hash_bytes,
        testing::{find_word, TestIndex, KIND_FIELD, KIND_TYPE},
        ManualSemantic, SemanticStatus,
    };
    use rove_theme::Color;

    const PATH: &str = "Assets/AccountState.cs";
    const SOURCE: &str =
        "enum AccountState { Bound }\nclass Migration { AccountState State() => AccountState.Bound; }\n";
    let settings = |enabled| {
        serde_json::json!({
            "editor.semanticHighlighting.enabled": enabled,
            "editor.semanticTokenColorCustomizations": {
                "rules": { "enum": "#123456", "enumMember": "#dca987" },
            },
        })
        .to_string()
    };
    let fixture = Fixture::new(&settings(true));
    fixture.file(PATH, SOURCE);
    let mut index = TestIndex::default();
    let file = index.file(PATH, hash_bytes(SOURCE.as_bytes()));
    let ty = index.symbol("Game|T:AccountState", "AccountState", KIND_TYPE, None);
    let member = index.symbol("Game|F:AccountState.Bound", "Bound", KIND_FIELD, Some(ty));
    let (line, col) = find_word(SOURCE, "AccountState", 0);
    index.def(ty, file, line, col);
    let (line, col) = find_word(SOURCE, "Bound", 0);
    index.def(member, file, line, col);
    let type_use = find_word(SOURCE, "AccountState", 2);
    index.reference(ty, file, type_use.0, type_use.1);
    let member_use = find_word(SOURCE, "Bound", 1);
    index.reference(member, file, member_use.0, member_use.1);
    let index_file = fixture.folder.path().join("index.idx");
    index.write(&index_file).unwrap();
    let ready = Arc::new(ManualSemantic::ready(Arc::new(
        rove_lang_cs::CsIndex::open(&index_file).unwrap(),
    )));
    let (view, cx, _) = fixture.open(
        Fake {
            references: vec![routed(
                PATH,
                u64::from(member_use.0),
                u64::from(member_use.1),
                5,
                Precision::Exact,
            )],
            ..Default::default()
        },
        cx,
    );
    view.update(cx, |v, cx| {
        v.attach_semantic(
            Some(Arc::new(ManualSemantic::unavailable(
                SemanticStatus::Building { percent: None },
            ))),
            cx,
        );
    });
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let first_peek = widget(&view, cx);
    let preview = first_peek.read_with(cx, |w, _| w.preview().clone());
    assert!(view.read_with(cx, |v, _| v.cs_buffers().get(PATH).is_none()));

    let colors = |code: &Entity<code_view::CodeView>, cx: &mut VisualTestContext| {
        code.read_with(cx, |code, _| {
            [type_use, member_use].map(|(line, col)| {
                code.merged_decorations(u64::from(line))?
                    .runs
                    .iter()
                    .find(|run| run.range.contains(&col))
                    .and_then(|run| run.style.foreground)
            })
        })
    };
    let expected = [
        Some(Color(0x12, 0x34, 0x56, 255)),
        Some(Color(0xdc, 0xa9, 0x87, 255)),
    ];
    let syntax_only = colors(&preview, cx);
    assert_ne!(syntax_only, expected);
    view.update(cx, |v, cx| v.attach_semantic(Some(ready), cx));
    refresh(cx);
    assert_eq!(colors(&preview, cx), expected);

    fixture.change(&settings(false), cx);
    refresh(cx);
    assert_eq!(colors(&preview, cx), syntax_only);
    fixture.change(&settings(true), cx);
    refresh(cx);
    assert_eq!(colors(&preview, cx), expected);

    let target = pos(u64::from(member_use.0), u64::from(member_use.1) + 1);
    double_click_preview(&first_peek, target, cx);
    assert!(peek(&view, cx).is_none());
    assert_eq!(active_tab(&view, cx).0, PATH);
    let editor = view.read_with(cx, |v, _| v.code_view().clone());
    assert_eq!(colors(&editor, cx), expected);

    press("shift-f12", cx);
    let opened_peek = widget(&view, cx);
    let opened_preview = opened_peek.read_with(cx, |w, _| w.preview().clone());
    assert!(view.read_with(cx, |v, _| v.cs_buffers().get(PATH).is_some()));
    assert_eq!(colors(&opened_preview, cx), expected);
}

#[gpui::test]
fn peek_drops_a_completed_semantic_result_after_switching_files(cx: &mut TestAppContext) {
    use rove_lang_cs::router::{
        hash_bytes,
        testing::{find_word, TestIndex, KIND_TYPE},
        ManualSemantic,
    };
    use rove_theme::Color;
    use std::sync::atomic::{AtomicBool, Ordering};

    const FIRST: &str = "Assets/Alpha.cs";
    const SECOND: &str = "Assets/Bravo.cs";
    const FIRST_TEXT: &str = " enum Alpha { One }\n";
    const SECOND_TEXT: &str = "class Bravo { }\n";
    let fixture = Fixture::new(
        r##"{"editor.semanticHighlighting.enabled":true,
             "editor.semanticTokenColorCustomizations":{"rules":{"enum":"#123456","class":"#dca987"}}}"##,
    );
    let mut index = TestIndex::default();
    let mut references = Vec::new();
    for (path, text, name) in [(FIRST, FIRST_TEXT, "Alpha"), (SECOND, SECOND_TEXT, "Bravo")] {
        fixture.file(path, text);
        let file = index.file(path, hash_bytes(text.as_bytes()));
        let ty = index.symbol(&format!("Game|T:{name}"), name, KIND_TYPE, None);
        let (line, col) = find_word(text, name, 0);
        assert_eq!((line, col), (0, 6));
        index.def(ty, file, line, col);
        references.push(routed(
            path,
            u64::from(line),
            u64::from(col),
            5,
            Precision::Exact,
        ));
    }
    let index_file = fixture.folder.path().join("switch.idx");
    index.write(&index_file).unwrap();
    let ready = Arc::new(ManualSemantic::ready(Arc::new(
        rove_lang_cs::CsIndex::open(index_file).unwrap(),
    )));
    let (view, cx, _) = fixture.open(
        Fake {
            references,
            ..Default::default()
        },
        cx,
    );
    view.update(cx, |v, cx| v.attach_semantic(Some(ready), cx));
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let peek = widget(&view, cx);
    let preview = peek.read_with(cx, |w, _| w.preview().clone());
    let color = |cx: &mut VisualTestContext| {
        preview.read_with(cx, |code, _| {
            code.merged_decorations(0)?
                .runs
                .iter()
                .find(|run| run.range.contains(&6))
                .and_then(|run| run.style.foreground)
        })
    };
    let resource = |path| Some(Resource::Workspace(WorkspacePath::new(path).unwrap()));
    assert_eq!(
        peek.read_with(cx, |w, _| w.preview_resource()),
        resource(FIRST)
    );
    assert_eq!(color(cx), Some(Color(0x12, 0x34, 0x56, 255)));

    let waiting = Arc::new(AtomicBool::new(false));
    let resumed = Arc::new(AtomicBool::new(false));
    let deadline = Duration::from_secs(1);
    let timer = cx.executor().timer(deadline);
    let waiting_for_switch = waiting.clone();
    let resumed_after_switch = resumed.clone();
    peek.update(cx, |peek, _| {
        peek.pause_next_semantic_result(async move {
            waiting_for_switch.store(true, Ordering::SeqCst);
            timer.await;
            resumed_after_switch.store(true, Ordering::SeqCst);
        });
    });
    view.update(cx, |v, cx| v.refresh_peek_semantic(cx));
    refresh(cx);
    assert!(waiting.load(Ordering::SeqCst), "第一个文件的着色结果已返回");
    assert!(!resumed.load(Ordering::SeqCst));

    press("f4", cx);
    assert_eq!(
        peek.read_with(cx, |w, _| w.preview_resource()),
        resource(SECOND)
    );
    assert!(!resumed.load(Ordering::SeqCst));
    let second_color = Some(Color(0xdc, 0xa9, 0x87, 255));
    assert_eq!(color(cx), second_color);

    cx.executor().advance_clock(deadline);
    refresh(cx);
    assert!(
        resumed.load(Ordering::SeqCst),
        "第一个文件的结果已越过等待点"
    );
    assert_eq!(
        peek.read_with(cx, |w, _| w.preview_resource()),
        resource(SECOND)
    );
    assert_eq!(
        color(cx),
        second_color,
        "迟到的枚举着色不能覆盖第二个文件的类名"
    );
}

#[gpui::test]
fn peek_shift_f12_shows_grouped_references_and_enter_opens_the_location(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, fake) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    // 查询点：当前文档、插入符位置。
    let (kind, point) = fake.points.lock().unwrap()[0].clone();
    assert!(matches!(kind, NavigationKind::References));
    assert_eq!(point.position, pos(3, 22));
    // 分组与计数：两个文件（Enemy 1、Player 3），总数 4，全部展开（≤ 100）。
    let (files, counts, total) = w.read_with(cx, |w, _| {
        let r = w.results().unwrap();
        (
            r.files
                .iter()
                .map(|f| f.label.to_string())
                .collect::<Vec<_>>(),
            r.files.iter().map(|f| f.count).collect::<Vec<_>>(),
            r.total(),
        )
    });
    assert_eq!(files, ["Enemy.cs", "Player.cs"]);
    assert_eq!(counts, [1, 3]);
    assert_eq!(total, 4);
    assert_eq!(
        w.read_with(cx, |w, _| w.title_text()),
        ("Move — 4 个位置".to_string(), None)
    );
    let rows = w.read_with(cx, |w, cx| w.list().unwrap().read(cx).widget.len());
    assert_eq!(rows, 2 + 4);
    // 初始选中查询点处的那一条（Player.cs 第 4 行第一个 Move），树有焦点（默认 tree）。
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(2));
    assert!(list_focused(&w, cx));
    assert!(context_has("referenceSearchVisible", cx));
    assert!(context_has("listFocus", cx));
    assert!(!context_has("inReferenceSearchEditor", cx));
    // 主编辑器留出了嵌入区域（18 行）。
    let zone = view.read_with(cx, |v, cx| v.code_view().read(cx).doc_zones.get(3));
    let lh = view.read_with(cx, |v, cx| v.code_view().read(cx).line_height());
    assert_eq!(zone, (Workbench::peek_default_lines() * lh).round() as f64);
    // 预览显示当前结果所在文件并选中匹配。
    let (preview_doc, selection) = w.read_with(cx, |w, cx| {
        (w.preview_resource(), w.preview().read(cx).selection())
    });
    assert_eq!(
        preview_doc,
        Some(Resource::Workspace(
            WorkspacePath::new("Assets/Player.cs").unwrap()
        ))
    );
    assert_eq!(
        (selection.start(), selection.end()),
        (pos(3, 20), pos(3, 24))
    );
    // ↑ 回到上一条（Player.cs 的声明），预览跟随。
    press("up", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(1));
    // ↑↑ 越过 Player.cs 的文件行到 Enemy.cs 的结果，Enter → 在编辑器中打开并定位，窗口关闭。
    press("up up", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    press("enter", cx);
    cx.run_until_parked();
    refresh(cx);
    assert!(peek(&view, cx).is_none(), "Enter 后关闭速览");
    let (path, selection) = active_tab(&view, cx);
    assert_eq!(path, "Assets/Enemy.cs");
    assert_eq!(selection, Some(Span::new(pos(4, 10), pos(4, 14)).unwrap()));
    assert_eq!(
        view.read_with(cx, |v, cx| v.code_view().read(cx).doc_zones.get(3)),
        0.0
    );
}

#[gpui::test]
fn peek_result_double_click_focuses_the_destination_editor(cx: &mut TestAppContext) {
    for previously_open in [false, true] {
        let f = Fixture::new(r#"{ "workbench.editor.enablePreview": false }"#);
        let (view, cx, _) = f.open(
            Fake {
                references: move_references(),
                ..Default::default()
            },
            cx,
        );
        let existing_id = previously_open.then(|| {
            open_file(&view, "Assets/Enemy.cs", cx);
            let id = view.read_with(cx, |v, _| v.editor.active().current().unwrap().id);
            open_file(&view, "Assets/Player.cs", cx);
            assert!(view.read_with(cx, |v, _| v.editor.active().tabs.iter().any(|t| t.id == id)));
            id
        });
        caret(&view, pos(3, 22), cx);
        press("shift-f12", cx);
        let w = widget(&view, cx);
        let bounds = cx
            .debug_bounds("peek-results")
            .expect("rendered results tree");
        let y = w.read_with(cx, |w, cx| {
            let tree = &w.list().unwrap().read(cx).widget;
            let row = (0..tree.len())
                .find(|&i| {
                    tree.row(i)
                        .is_some_and(|r| r.id == ItemId(Node::Item(0).id()))
                })
                .expect("Enemy.cs result row");
            tree.row_top(row) + tree.row_height(row) / 2.0 - tree.scroll_top()
        });
        let point = gpui::point(bounds.center().x, bounds.top() + gpui::px(y));
        assert!(bounds.contains(&point));
        // Single click previews the target while the main editor still shows Player.cs.
        cx.simulate_click(point, Modifiers::none());
        refresh(cx);
        assert_eq!(active_tab(&view, cx).0, "Assets/Player.cs");
        assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
        assert!(list_focused(&w, cx));
        drop(w);

        // Replay the two result-tree clicks, without focusing anything after dispatch.
        cx.simulate_click(point, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            position: point,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: point,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        cx.run_until_parked();
        refresh(cx);
        assert!(peek(&view, cx).is_none());
        let expected = Span::new(pos(4, 10), pos(4, 14)).unwrap();
        assert_eq!(
            active_tab(&view, cx),
            ("Assets/Enemy.cs".to_owned(), Some(expected))
        );
        if let Some(id) = existing_id {
            assert_eq!(
                view.read_with(cx, |v, _| v.editor.active().current().unwrap().id),
                id
            );
        }
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        let selection = code.read_with(cx, |c, _| c.selection());
        assert_eq!(
            (selection.start(), selection.end()),
            (pos(4, 10), pos(4, 14))
        );
        assert!(
            cx.update(|window, cx| code.focus_handle(cx).is_focused(window)),
            "target selection was applied without editor focus (previously open: {previously_open})"
        );
    }
}

#[gpui::test]
fn peek_expansion_rule_100_expands_all_and_101_only_the_first_file(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let mut lines = String::new();
    for i in 0..60 {
        lines.push_str(&format!("    Move(); // {i}\n"));
    }
    for name in ["A", "B", "C"] {
        f.file(&format!("Assets/{name}.cs"), &lines);
    }
    let make = |total: usize| -> Vec<RoutedTarget> {
        (0..total)
            .map(|i| {
                let file = ["Assets/A.cs", "Assets/B.cs", "Assets/C.cs"][i % 3];
                routed(file, (i / 3) as u64, 4, 4, Precision::Exact)
            })
            .collect()
    };
    for (total, expect_all) in [(100usize, true), (101, false)] {
        let (view, cx, _) = f.open(
            Fake {
                references: make(total),
                ..Default::default()
            },
            cx,
        );
        caret(&view, pos(2, 18), cx);
        press("shift-f12", cx);
        let w = widget(&view, cx);
        let (expanded, counts, rows) = w.read_with(cx, |w, cx| {
            let list = w.list().unwrap().read(cx);
            let tree = list.widget.tree_model().unwrap();
            let expanded: Vec<bool> = (0..3)
                .map(|i| tree.is_expanded(&ItemId(Node::File(i).id())) == Some(true))
                .collect();
            let counts: Vec<usize> = w.results().unwrap().files.iter().map(|f| f.count).collect();
            (expanded, counts, list.widget.len())
        });
        if expect_all {
            assert_eq!(expanded, [true, true, true], "≤ 100：全部展开");
            assert_eq!(rows, 3 + 100);
        } else {
            assert_eq!(expanded, [true, false, false], "> 100：只展开第一个文件");
            assert_eq!(
                counts,
                [34, 34, 33],
                "折叠的文件旁显示数量（数据层一次算出）"
            );
            assert_eq!(rows, 3 + 34);
            // 折叠的文件行由渲染器显示数量：行数据里带着可展开标记与计数来源。
            let row = w.read_with(cx, |w, cx| {
                w.list().unwrap().read(cx).widget.row(1 + 34).unwrap()
            });
            assert_eq!(&*row.label, "B.cs");
            assert!(row.expandable && !row.expanded);
        }
        press("escape", cx);
        assert!(peek(&view, cx).is_none());
    }
}

#[gpui::test]
fn peek_escape_closes_unless_stable_peek(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    assert!(peek(&view, cx).is_some());
    press("escape", cx);
    assert!(peek(&view, cx).is_none(), "Esc（焦点在结果树）关闭");
    // 焦点在主编辑器里：`editorTextFocus && referenceSearchVisible` 那一条。
    press("shift-f12", cx);
    focus_code(&view, cx);
    assert!(context_has("referenceSearchVisible", cx));
    press("escape", cx);
    assert!(peek(&view, cx).is_none(), "Esc（焦点在主编辑器）关闭");
    // shift+escape 同样关闭。
    press("shift-f12", cx);
    press("shift-escape", cx);
    assert!(peek(&view, cx).is_none());

    f.change(r#"{ "editor.stablePeek": true }"#, cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    press("escape", cx);
    assert!(
        peek(&view, cx).is_some(),
        "stablePeek：Esc 不关闭（结果树）"
    );
    press("ctrl-k f2", cx);
    assert!(preview_focused(&w, cx));
    press("escape", cx);
    assert!(peek(&view, cx).is_some(), "stablePeek：Esc 不关闭（预览）");
    double_click_preview(&w, pos(3, 22), cx);
    assert!(peek(&view, cx).is_some(), "stablePeek：双击预览不关闭");
    assert_eq!(active_tab(&view, cx).0, "Assets/Player.cs");
}

#[gpui::test]
fn peek_f4_navigates_and_ctrl_k_f2_toggles_focus(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(2));
    press("f4", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(3));
    press("f4", cx);
    assert_eq!(
        w.read_with(cx, |w, _| w.current()),
        Some(0),
        "末尾循环到开头"
    );
    press("shift-f4", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(3));
    // 结果树聚焦时 F12 / Shift+F12 也是下一个 / 上一个（KEYBINDINGS 导航一节）。
    press("f12", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    press("shift-f12", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(3));
    // Ctrl+K F2 切到预览：上下文键 inReferenceSearchEditor / isInEmbeddedEditor。
    press("ctrl-k f2", cx);
    assert!(preview_focused(&w, cx));
    assert!(context_has("inReferenceSearchEditor", cx));
    assert!(context_has("isInEmbeddedEditor", cx));
    // 焦点在预览里 F4 仍然导航，焦点留在预览。
    press("f4", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    assert!(preview_focused(&w, cx));
    press("ctrl-k f2", cx);
    assert!(list_focused(&w, cx));
    // 焦点在主编辑器里按 F4：作用于这个编辑器上的速览。
    focus_code(&view, cx);
    press("f4", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(1));
    // 预览只读：输入不改变内容。
    press("ctrl-k f2", cx);
    let before = w.read_with(cx, |w, cx| w.preview_text(cx));
    cx.simulate_input("xyz");
    refresh(cx);
    assert_eq!(w.read_with(cx, |w, cx| w.preview_text(cx)), before);
    assert!(w.read_with(cx, |w, cx| w.preview().read(cx).is_read_only()));
}

#[gpui::test]
fn peek_default_focus_editor_puts_focus_in_the_preview(cx: &mut TestAppContext) {
    let f = Fixture::new(r#"{ "editor.peekWidgetDefaultFocus": "editor" }"#);
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert!(preview_focused(&w, cx));
    assert!(context_has("inReferenceSearchEditor", cx));
}

#[gpui::test]
fn peek_ctrl_enter_opens_to_the_side_and_keeps_the_window(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    // 行：Enemy.cs、r0、Player.cs、r1、r2（焦点）、r3 → 上移三行到 Enemy.cs 的结果。
    press("up up up", cx);
    press("ctrl-enter", cx);
    cx.run_until_parked();
    refresh(cx);
    let groups = view.read_with(cx, |v, _| v.editor.groups.len());
    assert_eq!(groups, 2, "在侧边的组里打开");
    let first = view.read_with(cx, |v, _| *v.editor.groups.keys().next().unwrap());
    // 焦点留在原来的组（速览仍在），旁边的组显示并定位到结果。
    let (path, selection) = view.read_with(cx, |v, _| {
        let side = v
            .editor
            .groups
            .iter()
            .find(|(g, _)| **g != first)
            .unwrap()
            .1;
        let tab = side.current().unwrap();
        (format!("{:?}", tab.resource), tab.view.selection.clone())
    });
    assert!(path.contains("Assets/Enemy.cs"), "{path}");
    assert_eq!(selection, Some(Span::new(pos(4, 10), pos(4, 14)).unwrap()));
    assert!(
        view.read_with(cx, |v, _| v.peek_widget(first, false))
            .is_some(),
        "旁边打开不关闭速览"
    );
}

#[gpui::test]
fn peek_definition_nested_peek_and_layered_escape(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, fake) = f.open(
        Fake {
            definitions: vec![routed("Assets/Player.cs", 2, 16, 4, Precision::Exact)],
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    // Enemy.cs 里 `p.Move()` 上 Alt+F12。
    open_file(&view, "Assets/Enemy.cs", cx);
    caret(&view, pos(4, 11), cx);
    press("alt-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(w.read_with(cx, |w, _| w.title_text()).0, "Move — 1 个定义");
    // 焦点到预览（定位在 Player.cs 的声明上），预览里再 Alt+F12：嵌套一层。
    press("ctrl-k f2", cx);
    assert!(preview_focused(&w, cx));
    assert!(context_has("editorHasDefinitionProvider", cx));
    press("alt-f12", cx);
    assert_eq!(w.read_with(cx, |w, cx| w.depth(cx)), 2);
    let (kind, point) = fake.points.lock().unwrap().last().cloned().unwrap();
    assert!(matches!(kind, NavigationKind::Definition));
    assert_eq!(
        point.resource,
        Resource::Workspace(WorkspacePath::new("Assets/Player.cs").unwrap())
    );
    // 内层的结果树有焦点：上下文键随层级——仍可见、焦点在内层的列表。
    let inner = w.read_with(cx, |w, _| w.nested().cloned()).unwrap();
    assert!(list_focused(&inner, cx));
    assert!(context_has("referenceSearchVisible", cx));
    // Esc 逐层返回：先关内层（焦点回到外层预览），再关外层。
    press("escape", cx);
    assert_eq!(w.read_with(cx, |w, cx| w.depth(cx)), 1);
    assert!(peek(&view, cx).is_some());
    assert!(preview_focused(&w, cx));
    assert!(context_has("inReferenceSearchEditor", cx));
    press("escape", cx);
    assert!(peek(&view, cx).is_none());
    assert!(!context_has("referenceSearchVisible", cx));
}

#[gpui::test]
fn peek_titles_mark_approximate_results_only(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let mut approx = move_references();
    approx[0].precision = Precision::Approximate;
    let (view, cx, _) = f.open(
        Fake {
            references: approx,
            definitions: vec![
                routed("Assets/Player.cs", 2, 16, 4, Precision::Approximate),
                routed("Assets/Enemy.cs", 2, 9, 5, Precision::Approximate),
            ],
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(
        w.read_with(cx, |w, _| w.title_text()),
        ("Move — 4 个位置".to_string(), Some("近似".to_string()))
    );
    press("escape", cx);
    press("alt-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(
        w.read_with(cx, |w, _| w.title_text()),
        (
            "Move — 2 个定义".to_string(),
            Some("近似 · 2 个候选".to_string())
        )
    );
}

struct MetadataView;
impl ExternalSnippetProvider for MetadataView {
    fn snippet(
        &self,
        target: &Target,
        _: Option<&Hover>,
        _: &Cancellation,
    ) -> Option<ExternalSnippet> {
        let key = rove_lang_cs::router::metadata_symbol_key(&target.resource)?;
        Some(ExternalSnippet {
            text: format!("// {key}\npublic class Transform : Component\n{{\n}}\n").into(),
            language: "csharp".into(),
            focus: Some(Span::new(pos(1, 13), pos(1, 22)).unwrap()),
        })
    }
}

#[gpui::test]
fn peek_external_symbol_shows_fallback_then_registered_snippet(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            definitions: vec![routed(
                "rove-cs-metadata:UnityEngine|T:UnityEngine.Transform",
                0,
                0,
                0,
                Precision::Exact,
            )],
            hover: Some(Hover {
                signature: "public class Transform".into(),
                documentation: "".into(),
                range: Span::new(pos(0, 0), pos(0, 1)).unwrap(),
            }),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(0, 7), cx);
    // #42 已注册元数据视图的提供方；索引里没有这个符号时提供方返回 `None`，仍显示保底的 `外部符号：<签名>`。
    assert!(!view.read_with(cx, |v, _| v.peek_external_snippets().is_fallback()));
    press("alt-f12", cx);
    let w = widget(&view, cx);
    assert_eq!(
        w.read_with(cx, |w, cx| w.preview_text(cx)).as_deref(),
        Some("外部符号：public class Transform")
    );
    assert_eq!(
        w.read_with(cx, |w, _| w.results().unwrap().files[0].label.to_string()),
        "Transform"
    );
    press("escape", cx);
    // 注册真正的提供方后显示元数据片段并定位。
    view.update(cx, |v, _| {
        v.peek_external_snippets().register(Arc::new(MetadataView))
    });
    press("alt-f12", cx);
    let w = widget(&view, cx);
    let text = w.read_with(cx, |w, cx| w.preview_text(cx)).unwrap();
    assert!(
        text.contains("public class Transform : Component"),
        "{text}"
    );
    let s = w.read_with(cx, |w, cx| w.preview().read(cx).selection());
    assert_eq!((s.start(), s.end()), (pos(1, 13), pos(1, 22)));
}

#[gpui::test]
fn peek_empty_results_and_unavailable_implementations_hint_without_a_window(
    cx: &mut TestAppContext,
) {
    let f = Fixture::new("{}");
    let (view, cx, fake) = f.open(Fake::default(), cx);
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    assert!(peek(&view, cx).is_none(), "空结果不留窗口");
    assert_eq!(
        cursor_hint(&view, cx).as_deref(),
        Some("未找到“Move”的引用")
    );
    // 实现关系不可用：不查询、不开窗口，光标处提示“未找到实现”。
    let queries = fake.points.lock().unwrap().len();
    press("ctrl-shift-f12", cx);
    assert!(peek(&view, cx).is_none());
    assert_eq!(cursor_hint(&view, cx).as_deref(), Some("未找到实现"));
    assert_eq!(fake.points.lock().unwrap().len(), queries);
}

#[gpui::test]
fn peek_implementation_empty_hint_expires_without_input(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let fake = Fake {
        implementations_available: true,
        ..Default::default()
    };
    let (view, cx, fake) = f.open(fake, cx);
    caret(&view, pos(3, 22), cx);
    press("ctrl-shift-f12", cx);
    assert!(peek(&view, cx).is_none());
    view.read_with(cx, |v, _| {
        let hint = v.shell.feedback.cursor_hint().unwrap();
        assert_eq!(hint.message.key.as_ref(), "peek.empty.implementations");
    });
    assert!(matches!(
        fake.points.lock().unwrap()[0].0,
        NavigationKind::Implementations
    ));

    cx.executor().advance_clock(Duration::from_millis(2999));
    cx.run_until_parked();
    assert!(cursor_hint(&view, cx).is_some());
    press("ctrl-shift-f12", cx);
    assert!(cursor_hint(&view, cx).is_some());

    // 第一条提示的计时到期时，新的提示仍保留自己的完整时限。
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(cursor_hint(&view, cx).is_some());
    cx.executor().advance_clock(Duration::from_millis(2999));
    cx.run_until_parked();
    assert_eq!(cursor_hint(&view, cx), None);
}

#[gpui::test]
fn peek_implementations_when_available_and_approximate_empty_hint(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let mut empty_approx = Fake {
        implementations: vec![routed("Assets/Enemy.cs", 0, 6, 5, Precision::Exact)],
        implementations_available: true,
        ..Default::default()
    };
    empty_approx.references = vec![];
    let (view, cx, fake) = f.open(empty_approx, cx);
    caret(&view, pos(0, 8), cx);
    press("ctrl-shift-f12", cx);
    let w = widget(&view, cx);
    assert!(matches!(
        fake.points.lock().unwrap()[0].0,
        NavigationKind::Implementations
    ));
    assert_eq!(
        w.read_with(cx, |w, _| w.title_text()).0,
        "Player — 1 个实现"
    );
}

#[gpui::test]
fn peek_reveal_on_markdown_result_opens_the_source(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: vec![routed("Docs/notes.md", 2, 6, 4, Precision::Approximate)],
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    press("enter", cx);
    cx.run_until_parked();
    refresh(cx);
    let (path, selection) = active_tab(&view, cx);
    assert_eq!(path, "Docs/notes.md");
    assert_eq!(selection, Some(Span::new(pos(2, 6), pos(2, 10)).unwrap()));
    let kind = view.read_with(cx, |v, _| v.editor.active().current().unwrap().kind.clone());
    assert_eq!(
        kind,
        crate::editors::settings::EditorKind::Text,
        "定位打开的是源码"
    );
}

#[gpui::test]
fn peek_shows_loading_after_300_ms_without_results(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            never_finish: true,
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    assert!(
        w.read_with(cx, |w, _| w.is_loading()),
        "窗口立即出现，不等数据"
    );
    assert!(!w.read_with(cx, |w, _| w.loading_visible()));
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(!w.read_with(cx, |w, _| w.loading_visible()));
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    assert!(
        w.read_with(cx, |w, _| w.loading_visible()),
        "300 ms 后显示“正在加载…”"
    );
    press("escape", cx);
    assert!(peek(&view, cx).is_none());
}

#[gpui::test]
fn peek_closing_releases_results_and_preview_documents(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    let mut weak = Vec::new();
    for _ in 0..100 {
        press("shift-f12", cx);
        let w = widget(&view, cx);
        let results = w.read_with(cx, |w, _| Arc::downgrade(w.results().unwrap()));
        let preview = w.read_with(cx, |w, _| w.preview().downgrade());
        let list = w.read_with(cx, |w, _| w.list().unwrap().downgrade());
        weak.push((results, preview, list, w.downgrade()));
        drop(w);
        press("escape", cx);
    }
    cx.run_until_parked();
    for (results, preview, list, widget) in &weak {
        assert!(results.upgrade().is_none(), "结果数据已释放");
        assert!(preview.upgrade().is_none(), "预览已释放");
        assert!(list.upgrade().is_none(), "结果树已释放");
        assert!(widget.upgrade().is_none(), "窗口已释放");
    }
    assert!(
        view.read_with(cx, |v, cx| v.code_view().read(cx).doc_zones.is_empty()),
        "嵌入区域已移除"
    );
}

#[gpui::test]
fn peek_closes_when_the_editor_switches_document(cx: &mut TestAppContext) {
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    assert!(peek(&view, cx).is_some());
    open_file(&view, "Assets/Enemy.cs", cx);
    assert!(peek(&view, cx).is_none());
}

/// #143：A → B，B 打开失败时不能把预览停在 A 上（正文是 A、叠加的却是 B 的命中区间，双击还会
/// 打开 A），而且再次选中 B 要重新尝试打开，不能被 `shown` 的缓存挡住。
#[gpui::test]
fn peek_preview_recovers_when_the_next_file_fails_to_open(cx: &mut TestAppContext) {
    let workspace = |p: &str| Resource::Workspace(WorkspacePath::new(p).unwrap());
    let f = Fixture::new("{}");
    let (view, cx, _) = f.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    // A：预览是 Player.cs。
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(2));
    assert_eq!(
        w.read_with(cx, |w, _| w.preview_resource()),
        Some(workspace("Assets/Player.cs"))
    );
    // B：选中之前把 Enemy.cs 删掉，打开必然失败。
    std::fs::remove_file(f.folder.path().join("Assets/Enemy.cs")).unwrap();
    press("up up up", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    // 预览里不再是 A 的正文，而是错误占位；也没有预览文档。
    assert_eq!(w.read_with(cx, |w, _| w.preview_resource()), None);
    let text = w
        .read_with(cx, |w, cx| w.preview_text(cx))
        .unwrap_or_default();
    assert!(
        text.contains("无法打开") && text.contains("Enemy.cs"),
        "{text}"
    );
    assert!(
        !text.contains("class Player"),
        "预览仍是上一个文件的正文：{text}"
    );
    // 双击预览不会打开 A：窗口还在（真打开了会以 `side = false` 关掉整个速览）。
    double_click_preview(&w, pos(0, 1), cx);
    assert!(peek(&view, cx).is_some(), "双击失败的预览不打开任何文件");
    assert!(preview_focused(&w, cx));
    press("ctrl-k f2", cx);
    assert!(list_focused(&w, cx));
    // 文件回来后再次选中 B：重新尝试打开，预览换成 B。
    f.file("Assets/Enemy.cs", ENEMY);
    press("down", cx);
    assert_eq!(
        w.read_with(cx, |w, _| w.preview_resource()),
        Some(workspace("Assets/Player.cs")),
        "先回到 A"
    );
    press("up", cx);
    assert_eq!(w.read_with(cx, |w, _| w.current()), Some(0));
    assert_eq!(
        w.read_with(cx, |w, _| w.preview_resource()),
        Some(workspace("Assets/Enemy.cs")),
        "再次选中 B 会重新打开"
    );
    let selection = w.read_with(cx, |w, cx| w.preview().read(cx).selection());
    assert_eq!(
        (selection.start(), selection.end()),
        (pos(4, 10), pos(4, 14))
    );
}

#[test]
fn peek_keybindings_match_the_navigation_table() {
    // 导航一节里这些命令的每一行（键 + when）都必须原样出现在生效的默认键位表里。
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/compat/KEYBINDINGS.md"),
    )
    .unwrap();
    let section = doc
        .split("### 导航")
        .nth(1)
        .unwrap()
        .split("\n### ")
        .next()
        .unwrap();
    let ids: Vec<&str> = crate::peek::registry::COMMANDS
        .iter()
        .map(|c| c.0)
        .collect();
    let defaults = rove_commands::keybindings::default_rules();
    let mut checked = 0;
    for row in section.lines().filter(|l| l.starts_with("| P")) {
        let cells: Vec<&str> = row.split(" | ").collect();
        let strip = |s: &str| s.trim().trim_matches('`').replace("\\|", "|");
        let (key, command, when) = (
            strip(cells[1]),
            strip(cells[2]),
            strip(cells[3].trim_end_matches('|')),
        );
        if !ids.contains(&command.as_str()) {
            continue;
        }
        checked += 1;
        assert!(
            defaults.iter().any(|d| {
                d.rule.command == command
                    && d.rule.key.as_deref() == Some(key.as_str())
                    && d.rule.when.as_deref().unwrap_or("") == when
            }),
            "{key} {command} {when}"
        );
    }
    assert_eq!(checked, 14, "导航一节里速览相关的 14 行");
}

/// 速览用 #40 装配的正式 `CsRouter`（不注入替身）：引用落在一个**有未保存修改**的打开文件里时，
/// 位置经 #38 的映射平移到当前文本，且未修改的行仍然精确（与 `router` 集成测试的同类断言对齐）。
#[gpui::test]
fn peek_uses_the_nav_router_and_maps_unsaved_edits(cx: &mut TestAppContext) {
    use rove_base::{ByteOffset, ByteRange, TextEdit};
    use rove_lang_cs::router::testing::{
        find_word, sample_index, HERO_CS, HERO_PATH, PLAYER_CS, PLAYER_PATH,
    };
    use rove_lang_cs::router::{ManualSemantic, SemanticSource};

    let folder = tempfile::tempdir().unwrap();
    for (path, text) in [(PLAYER_PATH, PLAYER_CS), (HERO_PATH, HERO_CS)] {
        let full = folder.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    let file = folder.path().join("index.idx");
    sample_index(PLAYER_CS, HERO_CS).0.write(&file).unwrap();
    let index = Arc::new(rove_lang_cs::CsIndex::open(&file).unwrap());
    let semantic: Arc<dyn SemanticSource> = Arc::new(ManualSemantic::ready(index));
    let root: PathBuf = folder.path().into();
    let (view, cx) = cx.add_window_view(|_, cx| Workbench::new(root, Instant::now(), cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.attach_semantic(Some(semantic), cx));
    // Hero.cs 与 Player.cs 都以固定标签打开（Hero.cs 留在后台，它的缓冲区仍登记在路由里）。
    for path in [HERO_PATH, PLAYER_PATH] {
        view.update(cx, |v, cx| {
            v.open_documents()
                .open(
                    Resource::Workspace(WorkspacePath::new(path).unwrap()),
                    OpenOptions {
                        preview_tab: false,
                        ..OpenOptions::default()
                    },
                    Cancellation::default(),
                )
                .unwrap();
            cx.notify();
        });
        refresh(cx);
    }
    focus_code(&view, cx);
    let hero = WorkspacePath::new(HERO_PATH).unwrap();
    let before = view
        .read_with(cx, |v, _| v.cs_buffers().get(HERO_PATH))
        .expect("Hero.cs 已登记给路由")
        .text;
    // 未保存的编辑（M3 编辑事务经 `cs_buffers().edited` 登记）：Hero.cs 开头插入两行。
    let inserted = "// one\n// two\n";
    let after = Arc::new(rove_buffer::RopeText::new(format!("{inserted}{HERO_CS}")));
    view.read_with(cx, |v, _| {
        v.cs_buffers()
            .edited(
                &hero,
                &*before,
                &TextEdit {
                    version: before.version(),
                    range: ByteRange::new(ByteOffset(0), ByteOffset(0)).unwrap(),
                    inserted: inserted.into(),
                },
                after,
            )
            .unwrap()
    });
    // Player.cs 里 `Move` 的声明上 Shift+F12。
    let (line, col) = find_word(PLAYER_CS, "Move", 0);
    caret(&view, pos(line as u64, col as u64 + 1), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    let (line_in_hero, _) = find_word(HERO_CS, "Move", 0);
    let hero_items = w.read_with(cx, |w, _| {
        let r = w.results().unwrap();
        let f = r
            .files
            .iter()
            .find(|f| f.resource == Resource::Workspace(hero.clone()))
            .expect("Hero.cs 里的引用")
            .clone();
        r.items[f.items()]
            .iter()
            .map(|i| (i.range.start().line.0, i.precision))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        hero_items,
        [(line_in_hero as u64 + 2, Precision::Exact)],
        "未修改的行精确平移两行"
    );
    assert_eq!(
        w.read_with(cx, |w, _| w.title_text()).1,
        None,
        "精确结果无标记"
    );
}

#[gpui::test]
fn context_basket_peek_menu_uses_the_configured_surrounding_lines(cx: &mut TestAppContext) {
    let fixture = Fixture::new(r#"{"rove.contextBasket.contextLines": 1}"#);
    let (view, cx, _) = fixture.open(
        Fake {
            references: move_references(),
            ..Default::default()
        },
        cx,
    );
    view.update(cx, |view, _| view.basket.use_test_state());
    caret(&view, pos(3, 22), cx);
    press("shift-f12", cx);
    assert!(list_focused(&widget(&view, cx), cx));
    cx.simulate_keystrokes("shift-f10");
    super::basket_tests::click_basket_menu(cx, 0);
    view.read_with(cx, |view, _| {
        let [item] = view.basket.contents.items() else {
            panic!("one reference is expected");
        };
        assert_eq!(item.path.as_str(), "Assets/Player.cs");
        assert_eq!((item.lines.first(), item.lines.last()), (3, 5));
    });
    assert!(list_focused(&widget(&view, cx), cx));
}

#[gpui::test]
fn missing_unity_projects_shift_f12_recovers_with_real_indexer(cx: &mut TestAppContext) {
    use rove_lang_cs::lifecycle::{IndexLifecycle, IndexState, LifecycleConfig, ProcessBuilder};
    use std::time::Duration;
    if std::env::var_os("ROVE_INDEXER_CS").is_none() {
        eprintln!("已跳过：未配置 ROVE_INDEXER_CS");
        return;
    }
    let f = Fixture::new("{}");
    f.file(
        "ProjectSettings/ProjectVersion.txt",
        "m_EditorVersion: 2022.3.0f1",
    );
    let (view, cx, _) = f.open(Fake::default(), cx);
    let cache = tempfile::tempdir().unwrap();
    let lifecycle = IndexLifecycle::start(
        f.folder.path().into(),
        LifecycleConfig::new(true, Ok(cache.path().into())),
        Arc::new(ProcessBuilder::default().with_resident(false)),
    );
    let initial =
        lifecycle.wait_until(Duration::from_secs(15), |s| s.state != IndexState::Checking);
    assert_eq!(initial.state, IndexState::MissingProjectFiles);
    view.update(cx, |v, cx| {
        v.set_peek_queries(None);
        v.attach_index(lifecycle, cx);
    });
    refresh(cx);
    caret(&view, pos(2, 17), cx);
    press("shift-f12", cx);
    let hint = cursor_hint(&view, cx);
    assert!(
        hint.as_deref().is_some_and(|s| s.contains(".csproj")),
        "{hint:?}"
    );
    let runtimes = std::process::Command::new("dotnet")
        .arg("--list-runtimes")
        .output()
        .unwrap();
    let corelib = String::from_utf8_lossy(&runtimes.stdout)
        .lines()
        .find_map(|line| {
            let (version, folder) = line
                .strip_prefix("Microsoft.NETCore.App ")?
                .split_once(" [")?;
            let path = PathBuf::from(folder.strip_suffix(']')?)
                .join(version)
                .join("System.Private.CoreLib.dll");
            (version.starts_with("9.") && path.is_file()).then_some(path)
        })
        .expect(".NET 9 runtime");
    let project = format!(
        r#"<Project><PropertyGroup><AssemblyName>Game</AssemblyName></PropertyGroup><ItemGroup><Compile Include="Assets/Player.cs"/><Compile Include="Assets/Enemy.cs"/><Reference Include="System.Private.CoreLib"><HintPath>{}</HintPath></Reference></ItemGroup></Project>"#,
        corelib.display()
    );
    // 只写入文件，通过真实工作区监听触发重建。额外注入 Created 会导致重复重建。
    assert!(view.read_with(cx, |v, _| v.workspace_events.is_some()));
    f.file("Game.csproj", &project);
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        cx.run_until_parked();
        let status = view.read_with(cx, |v, _| v.index.status().clone());
        if matches!(
            status.state,
            IndexState::Ready | IndexState::Failed(_) | IndexState::NotInstalled
        ) {
            break status;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.state, IndexState::Ready, "{status:?}");
    assert_eq!(status.info.files, 2);
    refresh(cx);
    focus_code(&view, cx);
    caret(&view, pos(2, 17), cx);
    press("shift-f12", cx);
    let w = widget(&view, cx);
    w.read_with(cx, |w, _| {
        let r = w.results().expect("reference results");
        assert!(
            r.items.iter().any(
                |item| r.files[item.file as usize].label.as_ref() == "Enemy.cs"
                    && item.range.start() == pos(4, 10)
                    && item.precision == Precision::Exact
            ),
            "{r:?}"
        );
    });
}
