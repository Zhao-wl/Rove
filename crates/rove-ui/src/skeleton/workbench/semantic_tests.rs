//! #59 入口集成测试（真实 GPUI 窗口 + 真实索引读取端 + 真实主题引擎）：
//! 打开 `.cs` → 断言某个字段的 token 类型、修饰符与**最终颜色**；三值开关与 `[csharp]` 覆盖；
//! 关闭时一次查询都不发；只让被覆盖的行失效；不生效的 `#if` 区域整行置灰；大文件关闭并登记原因。

use super::*;
use crate::code_view::Feature;
use gpui::{TestAppContext, VisualTestContext};
use rove_lang_cs::router::testing::{find_word, TestIndex, KIND_FIELD, KIND_METHOD, KIND_TYPE};
use rove_lang_cs::router::{hash_bytes, ManualSemantic, SemanticSource};
use rove_lang_cs::CsIndex;
use rove_theme::Color;

const PATH: &str = "Assets/Unit.cs";
const SRC: &str = "namespace Game
{
    public class Unit
    {
        public const int MaxHealth = 100;
        private readonly string _name;
        private int _health;

        public void Hit(int amount)
        {
            _health -= amount + MaxHealth;
        }
#if UNITY_EDITOR
        void EditorOnly() { }
#endif
    }
}
";

/// 不生效的预处理区域：`#if UNITY_EDITOR` 的三行（0 起算）。
fn inactive_lines() -> (u32, u32) {
    let start = SRC[..SRC.find("#if UNITY_EDITOR").unwrap()]
        .matches('\n')
        .count() as u32;
    (start, start + 3)
}

fn build_index(source: &str) -> TestIndex {
    let mut t = TestIndex::default();
    let f = t.file(PATH, hash_bytes(source.as_bytes()));
    let unit = t.symbol("Game|T:Game.Unit", "Unit", KIND_TYPE, None);
    let max = t.symbol("Game|F:Game.Unit.MaxHealth", "MaxHealth", KIND_FIELD, None);
    let name = t.symbol("Game|F:Game.Unit._name", "_name", KIND_FIELD, None);
    let health = t.symbol("Game|F:Game.Unit._health", "_health", KIND_FIELD, None);
    let hit = t.symbol(
        "Game|M:Game.Unit.Hit(System.Int32)",
        "Hit",
        KIND_METHOD,
        None,
    );
    for (sym, word, defs, refs) in [
        (unit, "Unit", 1, 0),
        (max, "MaxHealth", 1, 1),
        (name, "_name", 1, 0),
        (health, "_health", 1, 1),
        (hit, "Hit", 1, 0),
    ] {
        for nth in 0..defs + refs {
            let (line, col) = find_word(source, word, nth);
            if nth < defs {
                t.def(sym, f, line, col);
            } else {
                t.reference(sym, f, line, col);
            }
        }
    }
    let (start, end) = inactive_lines();
    t.inactive.push((f, start, end));
    t
}

struct Project {
    folder: tempfile::TempDir,
    index: Arc<CsIndex>,
}

impl Project {
    fn new() -> Self {
        Self::with_index(SRC, build_index(SRC))
    }

    fn with_index(source: &str, index: TestIndex) -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("Assets")).unwrap();
        std::fs::write(folder.path().join(PATH), source).unwrap();
        let file = folder.path().join("index.idx");
        index.write(&file).unwrap();
        let index = Arc::new(CsIndex::open(&file).unwrap());
        Self { folder, index }
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workbench>, &'a mut VisualTestContext) {
        let root: PathBuf = self.folder.path().into();
        let (view, cx) = cx.add_window_view(|_, cx| Workbench::new(root, Instant::now(), cx));
        cx.run_until_parked();
        let semantic: Arc<dyn SemanticSource> = Arc::new(ManualSemantic::ready(self.index.clone()));
        view.update(cx, |v, cx| v.attach_semantic(Some(semantic), cx));
        cx.run_until_parked();
        (view, cx)
    }
}

fn refresh(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    cx.run_until_parked();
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
    refresh(cx);
}

/// 某一行某一列（源字节列）上最终合并出来的样式。
fn style_at(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    (line, col): (u32, u32),
) -> Option<crate::code_view::TextStyle> {
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.read_with(cx, |c, _| {
        let merged = c.merged_decorations(u64::from(line))?;
        merged
            .runs
            .iter()
            .find(|r| r.range.start <= col && col < r.range.end)
            .map(|r| r.style)
    })
}

fn line_opacity(view: &Entity<Workbench>, cx: &mut VisualTestContext, line: u64) -> Option<u8> {
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.read_with(cx, |c, _| c.merged_decorations(line)?.line.opacity)
}

/// 本窗口当前主题下某个语义 token 的颜色（测试与实现用同一条解析路径，但各自独立调用）。
fn expected_color(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    ty: &str,
    mods: &[&str],
) -> Option<Color> {
    view.read_with(cx, |v, _| {
        v.resolved_theme()
            .semantic_token_style(ty, mods, "csharp")
            .foreground
    })
}

#[gpui::test]
fn csharp_semantic_override_applies_before_the_first_query(cx: &mut TestAppContext) {
    use rove_config::{SettingsOptions, SettingsService};

    let project = Project::new();
    for enabled in [false, true] {
        let user = tempfile::tempdir().unwrap();
        std::fs::write(
            user.path().join("settings.json"),
            serde_json::json!({
                "[csharp]": { "editor.semanticHighlighting.enabled": enabled },
            })
            .to_string(),
        )
        .unwrap();
        let mut options = SettingsOptions::new(user.path(), user.path().join("backup"));
        options.watch = None;
        let settings: Arc<dyn Settings> = Arc::new(SettingsService::open(
            options,
            crate::app_settings::registry().unwrap(),
        ));
        let root = project.folder.path().to_path_buf();
        let (view, window) = cx.add_window_view(|_, cx| {
            Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx)
                .unwrap()
        });
        let source: Arc<dyn SemanticSource> =
            Arc::new(ManualSemantic::ready(project.index.clone()));
        view.update(window, |view, cx| view.attach_semantic(Some(source), cx));
        open_file(&view, PATH, window);
        view.read_with(window, |view, _| {
            assert_eq!(view.semantic_highlighting_on(), enabled);
            assert_eq!(view.semantic_query_count() > 0, enabled);
        });
    }
}

#[gpui::test]
fn csharp_semantic_customizations_merge_without_affecting_other_languages(cx: &mut TestAppContext) {
    use crate::code_view::TextDecoration;
    use rove_config::{SettingsOptions, SettingsService};

    let project = Project::new();
    for enabled in [false, true] {
        let user = tempfile::tempdir().unwrap();
        std::fs::write(
            user.path().join("settings.json"),
            serde_json::json!({
                "workbench.colorTheme": "Dark 2026",
                "editor.semanticHighlighting.enabled": "configuredByTheme",
                "editor.semanticTokenColorCustomizations": {
                    "enabled": !enabled,
                    "rules": { "class": "#123456", "variable.readonly": "#112233" },
                    "[Dark 2026]": {
                        "rules": { "variable.readonly": { "foreground": "#556677", "italic": true } }
                    }
                },
                "[csharp]": {
                    "editor.semanticTokenColorCustomizations": {
                        "enabled": enabled,
                        "rules": { "variable.readonly": "#224466" },
                        "[Dark 2026]": {
                            "rules": { "variable.readonly": { "foreground": "#778899", "underline": true } }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut options = SettingsOptions::new(user.path(), user.path().join("backup"));
        options.watch = None;
        let settings = Arc::new(SettingsService::open(
            options,
            crate::app_settings::registry().unwrap(),
        ));
        let root = project.folder.path().to_path_buf();
        let (view, window) = cx.add_window_view(|_, cx| {
            Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx)
                .unwrap()
        });
        let source: Arc<dyn SemanticSource> =
            Arc::new(ManualSemantic::ready(project.index.clone()));
        view.update(window, |view, cx| view.attach_semantic(Some(source), cx));
        open_file(&view, PATH, window);
        let queries = view.read_with(window, |view, _| {
            assert_eq!(view.semantic_highlighting_on(), enabled);
            let theme = view.resolved_theme();
            assert_eq!(theme.semantic_highlighting(), !enabled);
            assert_eq!(theme.semantic_highlighting_for_language("java"), !enabled);
            let java = theme.semantic_token_style("variable", &["readonly"], "java");
            assert_eq!(java.foreground, Some(Color(0x55, 0x66, 0x77, 0xff)));
            assert_ne!(java.underline, Some(true));
            view.semantic_query_count()
        });
        if !enabled {
            assert_eq!(queries, 0);
            continue;
        }
        assert!(queries > 0);
        let field = find_word(SRC, "MaxHealth", 0);
        let class = find_word(SRC, "Unit", 0);
        let dark = style_at(&view, window, field).unwrap();
        assert_eq!(dark.foreground, Some(Color(0x77, 0x88, 0x99, 0xff)));
        assert_eq!(dark.italic, Some(true));
        assert_eq!(dark.underline, Some(TextDecoration::Foreground));
        assert_eq!(
            style_at(&view, window, class).unwrap().foreground,
            Some(Color(0x12, 0x34, 0x56, 0xff))
        );
        view.update(window, |view, _| {
            view.theme_service.preview("Light Modern").unwrap()
        });
        refresh(window);
        let light = style_at(&view, window, field).unwrap();
        assert_eq!(light.foreground, Some(Color(0x22, 0x44, 0x66, 0xff)));
        assert_ne!(light.underline, Some(TextDecoration::Foreground));
        assert_eq!(
            view.read_with(window, |view, _| view.semantic_query_count()),
            queries
        );
    }
}

#[gpui::test]
fn opening_a_cs_file_colours_a_field_by_its_semantic_token(cx: &mut TestAppContext) {
    let project = Project::new();
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    cx.run_until_parked();
    refresh(cx);

    let group = view.read_with(cx, |v, _| v.editor.focused);
    let token_at = |cx: &mut VisualTestContext, (line, col): (u32, u32)| {
        view.read_with(cx, |v, _| v.semantic_token_at(group, false, line, col))
    };

    // `const` 字段（C# 里 `const` 就是字段）：token 类型 variable、修饰符
    // declaration + static + readonly，最终颜色由回退表的
    // `variable.readonly → variable.other.constant` 给出。
    let konst = find_word(SRC, "MaxHealth", 0);
    assert_eq!(
        token_at(cx, konst),
        Some((
            "variable".to_owned(),
            vec![
                "declaration".to_owned(),
                "static".to_owned(),
                "readonly".to_owned()
            ]
        ))
    );
    let const_style = style_at(&view, cx, konst).expect("常量应有装饰");
    let const_expected = expected_color(
        &view,
        cx,
        "variable",
        &["declaration", "static", "readonly"],
    )
    .expect("variable.readonly 走回退表一定有颜色");
    assert_eq!(const_style.foreground, Some(const_expected));

    // 普通字段 `_health`：token 类型 field、声明处带 declaration、引用处没有。
    let decl = find_word(SRC, "_health", 0);
    let use_ = find_word(SRC, "_health", 1);
    assert_eq!(
        token_at(cx, decl),
        Some(("field".to_owned(), vec!["declaration".to_owned()]))
    );
    assert_eq!(token_at(cx, use_), Some(("field".to_owned(), Vec::new())));
    // `readonly` 字段的修饰符也取到了（索引里没有，由本文件的语法树补）。
    assert_eq!(
        token_at(cx, find_word(SRC, "_name", 0)),
        Some((
            "field".to_owned(),
            vec!["declaration".to_owned(), "readonly".to_owned()]
        ))
    );
    // VS Code 的 `tokenClassificationRegistry` 里没有 `field` 这一条回退规则，主题也没写
    // `semanticTokenColors.field`：这一列保持语法高亮的颜色，与 VS Code 一致。
    assert_eq!(
        expected_color(&view, cx, "field", &["declaration"]),
        None,
        "回退表里没有 field"
    );

    // 类名：class → `entity.name.type.class`。
    let ty = find_word(SRC, "Unit", 0);
    let class_style = style_at(&view, cx, ty).expect("类名应有装饰");
    let class_expected =
        expected_color(&view, cx, "class", &["declaration"]).expect("class 有回退");
    assert_eq!(class_style.foreground, Some(class_expected));

    // 只让**真正被语义样式覆盖的行**失效：没有样式的 token（field）与空行、`{`、`}` 都不在集合里。
    let invalid = view.read_with(cx, |v, _| v.semantic_invalidated_lines(group, false));
    let covered: Vec<u64> = invalid.iter().flat_map(|r| r.clone()).collect();
    assert!(covered.contains(&u64::from(ty.0)), "{invalid:?}");
    assert!(covered.contains(&u64::from(konst.0)), "{invalid:?}");
    assert!(!covered.contains(&0), "命名空间那一行没有 token，不该失效");
    assert!(!covered.contains(&1), "只有 `{{` 的行不该失效");
    assert!(
        !covered.contains(&u64::from(decl.0)),
        "field 没有样式，不必让这一行失效：{invalid:?}"
    );
}

#[gpui::test]
fn editing_a_csharp_method_only_hides_semantic_color_until_the_new_index(cx: &mut TestAppContext) {
    use rove_base::{Position, Utf8Column};
    use rove_lang_cs::router::{L2Snapshot, SemanticStatus};

    let project = Project::new();
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    let mark = find_word(SRC, "MaxHealth", 1);
    let unchanged = find_word(SRC, "MaxHealth", 0);
    let color = expected_color(&view, cx, "variable", &["static", "readonly"]).unwrap();
    assert_eq!(
        style_at(&view, cx, mark).and_then(|s| s.foreground),
        Some(color)
    );

    let code = view.read_with(cx, |view, _| view.code_view().clone());
    code.update(cx, |code, cx| {
        let end = Position {
            line: rove_base::Line(u64::from(mark.0)),
            column: Utf8Column(u64::from(mark.1) + "MaxHealth".len() as u64),
        };
        code.set_selection(crate::code_view::Selection::caret(end), None, cx);
    });
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    cx.simulate_input(" + 1");
    refresh(cx);
    assert_ne!(
        style_at(&view, cx, mark).and_then(|s| s.foreground),
        Some(color)
    );
    assert_eq!(
        style_at(&view, cx, unchanged).and_then(|s| s.foreground),
        Some(color)
    );

    let save = crate::save::registry::action_for("workbench.action.files.save").unwrap();
    cx.update(|window, cx| window.dispatch_action(save, cx));
    refresh(cx);
    let saved = std::fs::read_to_string(project.folder.path().join(PATH)).unwrap();
    assert_eq!(saved, SRC.replace("MaxHealth;", "MaxHealth + 1;"));
    assert_ne!(
        style_at(&view, cx, mark).and_then(|s| s.foreground),
        Some(color)
    );

    let new_index = project.folder.path().join("after-save.idx");
    build_index(&saved).write(&new_index).unwrap();
    let new_index = Arc::new(CsIndex::open(&new_index).unwrap());
    let semantic = ManualSemantic::ready(new_index.clone());
    semantic.set(
        Some(L2Snapshot {
            holder: new_index,
            generation: 2,
            trusted: true,
        }),
        SemanticStatus::Ready,
    );
    let before = view.read_with(cx, |v, _| v.shell.feedback.notifications().len());
    view.update(cx, |v, cx| v.attach_semantic(Some(Arc::new(semantic)), cx));
    refresh(cx);
    assert_eq!(
        style_at(&view, cx, mark).and_then(|s| s.foreground),
        Some(color)
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.shell.feedback.notifications().len()),
        before
    );
}

#[gpui::test]
fn switching_csharp_documents_clears_old_semantics_when_the_index_is_unavailable(
    cx: &mut TestAppContext,
) {
    use rove_lang_cs::router::SemanticStatus;

    let project = Project::new();
    const OTHER: &str = "Assets/Other.cs";
    std::fs::write(project.folder.path().join(OTHER), SRC).unwrap();
    let source = Arc::new(ManualSemantic::ready(project.index.clone()));
    let (view, cx) = project.open(cx);
    view.update(cx, |view, cx| {
        view.attach_semantic(Some(source.clone()), cx);
        view.set_semantic_setting(semantic_host::SemanticHighlighting::On, cx);
    });
    open_file(&view, PATH, cx);
    let line = u64::from(inactive_lines().0);
    assert!(line_opacity(&view, cx, line).is_some());

    source.set(None, SemanticStatus::Building { percent: None });
    open_file(&view, OTHER, cx);
    assert_eq!(line_opacity(&view, cx, line), None);
}

#[gpui::test]
fn losing_the_index_clears_semantic_decorations_in_the_open_document(cx: &mut TestAppContext) {
    use rove_lang_cs::router::SemanticStatus;

    let project = Project::new();
    let source = Arc::new(ManualSemantic::ready(project.index.clone()));
    let (view, cx) = project.open(cx);
    view.update(cx, |view, cx| {
        view.attach_semantic(Some(source.clone()), cx);
        view.set_semantic_setting(semantic_host::SemanticHighlighting::On, cx);
    });
    open_file(&view, PATH, cx);
    let line = u64::from(inactive_lines().0);
    assert!(line_opacity(&view, cx, line).is_some());

    source.set(None, SemanticStatus::Building { percent: None });
    view.update(cx, |view, cx| view.semantic_index_changed(cx));
    refresh(cx);
    assert_eq!(line_opacity(&view, cx, line), None);
}

#[gpui::test]
fn inactive_preprocessor_lines_are_dimmed(cx: &mut TestAppContext) {
    let project = Project::new();
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    cx.run_until_parked();
    refresh(cx);
    let (start, end) = inactive_lines();
    for line in start..end {
        assert_eq!(
            line_opacity(&view, cx, u64::from(line)),
            Some(0xaa),
            "第 {line} 行应置灰"
        );
    }
    assert_eq!(line_opacity(&view, cx, u64::from(end)), None);

    let queries = view.read_with(cx, |view, _| view.semantic_query_count());
    view.update(cx, |view, _| {
        view.theme_service.preview("Light+").unwrap();
    });
    refresh(cx);
    assert_eq!(line_opacity(&view, cx, u64::from(start)), Some(0x77));
    assert_eq!(line_opacity(&view, cx, u64::from(end)), None);
    assert_eq!(
        view.read_with(cx, |view, _| view.semantic_query_count()),
        queries
    );
}

/// 三值开关的读取：按 `[csharp]` 的语言作用域读，所以语言级覆盖自动生效（#13 负责作用域合并）。
#[test]
fn the_switch_reads_three_values_through_the_csharp_scope() {
    use rove_base::{Events, NoEvents, Result as CoreResult, Task, Value};
    use rove_config::{Scope, Settings, SettingsChange};

    /// 全局 `true`、`[csharp]` 覆盖为 `value`（设置层按作用域解析后给出的就是覆盖值）。
    struct Scoped(Option<Value>);
    impl Settings for Scoped {
        fn read(&self, key: &str, scope: &Scope) -> CoreResult<Value> {
            if key != "editor.semanticHighlighting.enabled" {
                return Err(rove_base::Error::NotFound);
            }
            match (&self.0, scope.language.as_deref()) {
                (Some(v), Some("csharp")) => Ok(v.clone()),
                _ => Ok(Value::Bool(true)),
            }
        }
        fn write(&self, _: Arc<str>, _: Scope, _: Value, _: Cancellation) -> Task<()> {
            Box::pin(async { Err(rove_base::Error::Unsupported) })
        }
        fn changes(&self) -> &dyn Events<SettingsChange> {
            &NoEvents
        }
    }
    use super::semantic_host::SemanticHighlighting as S;
    // 没有语言级覆盖：全局 `true`。
    assert_eq!(S::read(&Scoped(None)), S::On);
    // `[csharp]` 覆盖为 false / true / configuredByTheme。
    assert_eq!(S::read(&Scoped(Some(Value::Bool(false)))), S::Off);
    assert_eq!(S::read(&Scoped(Some(Value::Bool(true)))), S::On);
    assert_eq!(
        S::read(&Scoped(Some(Value::String("configuredByTheme".into())))),
        S::ConfiguredByTheme
    );
    // 未登记 / 读不到：默认 `configuredByTheme`。
    let defaults = crate::app_settings::defaults_only();
    assert_eq!(S::read(&*defaults), S::ConfiguredByTheme);
    // 三个取值的解析。
    assert!(S::On.resolve(false));
    assert!(!S::Off.resolve(true));
    assert!(S::ConfiguredByTheme.resolve(true));
    assert!(!S::ConfiguredByTheme.resolve(false));
}

#[gpui::test]
fn turning_the_switch_off_stops_every_query(cx: &mut TestAppContext) {
    use super::semantic_host::SemanticHighlighting as S;
    let project = Project::new();
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    cx.run_until_parked();
    // 默认 `configuredByTheme`，内置主题 Dark 2026 打开了 `semanticHighlighting`。
    assert!(view.read_with(cx, |v, _| v.semantic_highlighting_on()));
    assert!(
        view.read_with(cx, |v, _| v.semantic_query_count()) > 0,
        "开着时应发起过查询"
    );
    let konst = find_word(SRC, "MaxHealth", 0);
    let const_expected = expected_color(
        &view,
        cx,
        "variable",
        &["declaration", "static", "readonly"],
    )
    .unwrap();
    assert_eq!(
        style_at(&view, cx, konst).and_then(|s| s.foreground),
        Some(const_expected)
    );

    // 关掉：不再发起任何查询，装饰也清掉。
    view.update(cx, |v, cx| v.set_semantic_setting(S::Off, cx));
    cx.run_until_parked();
    refresh(cx);
    let after = view.read_with(cx, |v, _| v.semantic_query_count());
    open_file(&view, PATH, cx);
    cx.run_until_parked();
    refresh(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.semantic_query_count()),
        after,
        "关闭后不得再发起任何语义查询"
    );
    assert!(!view.read_with(cx, |v, _| v.semantic_highlighting_on()));
    assert_ne!(
        style_at(&view, cx, konst).and_then(|s| s.foreground),
        Some(const_expected),
        "关闭后不再有语义颜色"
    );
}

#[gpui::test]
fn a_large_document_switches_semantic_highlighting_off(cx: &mut TestAppContext) {
    let project = Project::new();
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    cx.run_until_parked();
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    assert!(code.read_with(cx, |c, _| c.semantic_enabled()));
    code.update(cx, |c, cx| {
        c.set_document_level(rove_buffer::SizeClass::Large, cx)
    });
    cx.run_until_parked();
    assert!(!code.read_with(cx, |c, _| c.semantic_enabled()));
    assert!(code
        .read_with(cx, |c, _| c.disabled_features())
        .contains(&Feature::SemanticHighlighting));
    // 关闭原因有登记过的界面字符串。
    assert!(!Feature::SemanticHighlighting.label_key().is_empty());
}

#[gpui::test]
fn csharp_reference_count_is_hidden_until_ready_and_opens_peek_on_click(cx: &mut TestAppContext) {
    let project = Project::new();
    let root = project.folder.path().to_path_buf();
    let (view, cx) = cx.add_window_view(|_, cx| Workbench::new(root, Instant::now(), cx));
    open_file(&view, PATH, cx);

    assert!(view.read_with(cx, |workbench, _| {
        workbench
            .theme
            .color("editorCodeLens.foreground")
            .unwrap()
            .is_some()
    }));
    let code = view.read_with(cx, |workbench, _| workbench.code_view().clone());
    assert!(code.read_with(cx, |code, _| code.visible_reference_lenses().is_empty()));

    let semantic = Arc::new(ManualSemantic::ready(project.index.clone()));
    view.update(cx, |workbench, cx| {
        workbench.attach_semantic(Some(semantic.clone()), cx)
    });
    cx.run_until_parked();
    assert!(code.read_with(cx, |code, _| {
        code.visible_reference_lenses()
            .iter()
            .any(|lens| &*lens.label == "0 个引用")
    }));
    refresh(cx);

    let (line, declaration_column) = find_word(SRC, "Unit", 0);
    let bounds = code.update(cx, |code, _| {
        let lens = code
            .visible_reference_lenses()
            .iter()
            .find(|lens| lens.line == u64::from(line))
            .unwrap();
        assert_eq!(&*lens.label, "0 个引用");
        assert_eq!(lens.declaration.column.0, u64::from(declaration_column));
        let bounds = code.reference_lens_bounds(u64::from(line)).unwrap();
        let declaration = lens.declaration;
        let declaration = code.point_for_position(declaration).unwrap();
        assert!(bounds.origin.y < declaration.y);
        bounds
    });

    let click = gpui::point(bounds.origin.x + gpui::px(12.0), bounds.center().y);
    cx.simulate_click(click, gpui::Modifiers::none());
    cx.run_until_parked();
    refresh(cx);
    let widget = view.read_with(cx, |workbench, _| {
        workbench
            .peek_widget(workbench.editor.focused, false)
            .expect("clicked reference peek")
    });
    widget.read_with(cx, |peek, _| {
        let results = peek.results().expect("exact peek results");
        assert_eq!(results.total(), 1);
        assert_eq!(peek.title_text(), ("Unit — 1 个位置".into(), None));
        assert_eq!(
            results.items[0].role,
            rove_lang_cs::router::TargetRole::Definition
        );
    });

    // 增量索引可以只换覆盖层，已打开的声明和基础代次都不变。
    const USAGE: &str = "class Uses { Game.Unit field; }";
    let mut updated = build_index(SRC);
    let usage = updated.file("Assets/Usage.cs", hash_bytes(USAGE.as_bytes()));
    let unit = updated
        .symbols
        .iter()
        .position(|symbol| symbol.key == "Game|T:Game.Unit")
        .unwrap() as u32;
    let (usage_line, column) = find_word(USAGE, "Unit", 0);
    updated.reference(unit, usage, usage_line, column);
    let updated_path = project.folder.path().join("updated.idx");
    updated.write(&updated_path).unwrap();
    let updated = ManualSemantic::ready(Arc::new(CsIndex::open(&updated_path).unwrap()));
    view.update(cx, |workbench, cx| {
        let before = workbench.cs_router().semantic_generation();
        semantic.set(updated.snapshot(), updated.status());
        assert_eq!(workbench.cs_router().semantic_generation(), before);
        let mut status = workbench.index.status().clone();
        status.state = rove_lang_cs::lifecycle::IndexState::Ready;
        status.revision += 1;
        workbench.index_status_changed(0, status, cx);
    });
    refresh(cx);
    assert!(code.read_with(cx, |code, _| {
        code.visible_reference_lenses()
            .iter()
            .any(|lens| lens.line == u64::from(line) && &*lens.label == "1 个引用")
    }));

    view.update(cx, |workbench, cx| workbench.attach_semantic(None, cx));
    refresh(cx);
    assert!(code.read_with(cx, |code, _| code.visible_reference_lenses().is_empty()));
}

#[gpui::test]
fn csharp_reference_count_aligns_with_nested_declarations_and_opens_each_member(
    cx: &mut TestAppContext,
) {
    let source = format!(
        "class Outer\n{{\n    class Inner\n    {{\n\t\tint First, Second;\n\t\tvoid Use() {{ First = 1; Second = 2; Second = 3; }}\n    }}\n}}\n// {}",
        "x".repeat(256)
    );
    let mut index = TestIndex::default();
    let file = index.file(PATH, hash_bytes(source.as_bytes()));
    for (key, name, kind, references) in [
        ("T:Outer.Inner", "Inner", KIND_TYPE, 0),
        ("F:Outer.Inner.First", "First", KIND_FIELD, 1),
        ("F:Outer.Inner.Second", "Second", KIND_FIELD, 2),
    ] {
        let symbol = index.symbol(&format!("Game|{key}"), name, kind, None);
        let (line, column) = find_word(&source, name, 0);
        index.def(symbol, file, line, column);
        for nth in 1..=references {
            let (line, column) = find_word(&source, name, nth);
            index.reference(symbol, file, line, column);
        }
    }
    let project = Project::with_index(&source, index);
    let (view, cx) = project.open(cx);
    open_file(&view, PATH, cx);
    let code = view.read_with(cx, |workbench, _| workbench.code_view().clone());

    let position = |line, column| Position {
        line: rove_base::Line(line),
        column: rove_base::Utf8Column(column),
    };
    let inner = position(2, 4);
    let field = position(4, 2);
    let first_selector = "reference-lens-1-false-4-0";
    let second_selector = "reference-lens-1-false-4-1";
    let inner_selector = "reference-lens-1-false-2-0";

    let verify_alignment = |cx: &mut VisualTestContext| {
        for (at, selector) in [(inner, inner_selector), (field, first_selector)] {
            let declaration = code.update(cx, |code, _| code.point_for_position(at).unwrap());
            let lens = cx.debug_bounds(selector).expect("painted reference count");
            assert_eq!(lens.origin.x, declaration.x);
            assert!(lens.origin.y < declaration.y);
        }
    };
    verify_alignment(cx);
    let initial_x = cx.debug_bounds(first_selector).unwrap().origin.x;

    code.update(cx, |code, cx| {
        let mut scroll = code.scroll_position();
        scroll.x = 14.0;
        code.set_scroll_position(scroll, false, cx);
    });
    refresh(cx);
    verify_alignment(cx);
    assert_eq!(
        cx.debug_bounds(first_selector).unwrap().origin.x,
        initial_x - gpui::px(14.0)
    );

    for (selector, symbol, total) in [(first_selector, "First", 2), (second_selector, "Second", 3)]
    {
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        refresh(cx);
        let peek = view.read_with(cx, |workbench, _| {
            workbench
                .peek_widget(workbench.editor.focused, false)
                .unwrap()
        });
        peek.read_with(cx, |peek, _| {
            assert_eq!(peek.results().unwrap().total(), total);
            assert_eq!(peek.title_text().0, format!("{symbol} — {total} 个位置"));
        });
        cx.simulate_keystrokes("escape");
        refresh(cx);
    }
}
