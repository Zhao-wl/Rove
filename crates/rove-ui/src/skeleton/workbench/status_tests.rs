//! #27 入口集成测试（真实 GPUI 窗口）：六个条目的顺序与文字、随光标与标签同步、GBK 文件的
//! 「自动识别」与「通过编码重新打开」、混合换行符、超大文件与只读、语言模式选择器。
//!
//! 运行：`cargo test -p rove-ui status_ -j 1`。
use super::*;
use crate::{
    documents::OpenOptions,
    shell::status::{Alignment, StatusEntry},
    status_items::registry as ids,
};
use gpui::{TestAppContext, VisualTestContext};
use rove_config::{SettingsOptions, SettingsService};

struct Fixture {
    _user: tempfile::TempDir,
    folder: tempfile::TempDir,
    service: Arc<SettingsService>,
}

impl Fixture {
    fn new(settings_json: &str) -> Self {
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("settings.json"), settings_json).unwrap();
        let mut options = SettingsOptions::new(user.path(), user.path().join("backup"));
        options.watch = None;
        let service = Arc::new(SettingsService::open(
            options,
            crate::app_settings::registry().unwrap(),
        ));
        Self {
            _user: user,
            folder: tempfile::tempdir().unwrap(),
            service,
        }
    }

    fn file(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let full = self.folder.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, bytes).unwrap();
    }

    fn path(&self, path: &str) -> PathBuf {
        self.folder.path().join(path)
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workbench>, &'a mut VisualTestContext) {
        let root: PathBuf = self.folder.path().into();
        let settings: Arc<dyn Settings> = self.service.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx)
                .unwrap()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.read(cx).focus));
        (view, cx)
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

fn open_file(view: &Entity<Workbench>, cx: &mut VisualTestContext, path: &str) {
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
    cx.run_until_parked();
    refresh(cx);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    refresh(cx);
}

/// 右侧条目，从左到右。只保留 #27 的条目：通知铃铛（#16，固定在最右）是否出现取决于有没有
/// 通知，与本 issue 无关；它和六个条目的相对顺序由 `status_items` 的登记表单元测试覆盖。
fn right_items(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    view.read_with(cx, |v, _| {
        v.shell
            .status_bar
            .items(&v.shell.contributions, Alignment::Right)
            .into_iter()
            .filter(|(id, _, _)| ids::ITEMS.iter().any(|(own, ..)| own == id))
            .map(|(id, _, entry)| (id.to_owned(), entry.text.clone()))
            .collect()
    })
}

fn entry(view: &Entity<Workbench>, cx: &mut VisualTestContext, id: &str) -> Option<StatusEntry> {
    view.read_with(cx, |v, _| v.shell.status_bar.get(id).cloned())
}

fn text_of(view: &Entity<Workbench>, cx: &mut VisualTestContext, id: &str) -> String {
    entry(view, cx, id).unwrap_or_default().text
}

fn tooltip_of(view: &Entity<Workbench>, cx: &mut VisualTestContext, id: &str) -> String {
    entry(view, cx, id)
        .and_then(|entry| entry.tooltip)
        .unwrap_or_default()
}

/// 点击一个状态栏条目：与 `render_status_bar` 的 `on_click` 走同一条路（条目的命令 →
/// `run_external_command`），选择器在下一帧打开。
fn click(view: &Entity<Workbench>, cx: &mut VisualTestContext, id: &str) {
    let command = view
        .read_with(cx, |v, _| {
            v.shell
                .status_bar
                .get(id)
                .and_then(|e| e.command.clone())
                .or_else(|| {
                    v.shell
                        .contributions
                        .get(id)
                        .and_then(|c| c.command.clone())
                })
        })
        .expect("条目有默认命令");
    view.update(cx, |v, cx| v.status_command(&command, &Value::Null, cx));
    cx.run_until_parked();
    refresh(cx);
}

fn pick_rows(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, cx| {
        let q = v.quick.view.as_ref().expect("浮层已创建").read(cx);
        let a = q.service.active().expect("浮层已打开");
        a.list
            .display_rows(0..a.list.len())
            .iter()
            .map(|r| r.label.to_string())
            .collect()
    })
}

fn pick_open(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |v, cx| {
        v.quick
            .view
            .as_ref()
            .is_some_and(|q| q.read(cx).service.active().is_some())
    })
}

/// 选中标签为 `label` 的那一行并回车。
fn pick(view: &Entity<Workbench>, cx: &mut VisualTestContext, label: &str) {
    let index = pick_rows(view, cx)
        .iter()
        .position(|row| row == label)
        .unwrap_or_else(|| panic!("找不到 {label}：{:?}", pick_rows(view, cx)));
    for _ in 0..index {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    refresh(cx);
}

fn document_text(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| {
        let text = &v
            .editor
            .active()
            .current()
            .and_then(Tab::opened)
            .unwrap()
            .document
            .text;
        let range = rove_base::Span::new(
            rove_base::ByteOffset(0),
            rove_base::ByteOffset(text.byte_len()),
        )
        .unwrap();
        let mut out = String::new();
        text.visit_chunks(range, &mut |chunk| out.push_str(chunk))
            .unwrap();
        out
    })
}

fn gbk(text: &str) -> Vec<u8> {
    let encoding = rove_buffer::settings::rs_encoding(&rove_buffer::Encoding::Gbk).unwrap();
    let (bytes, _, had_errors) = encoding.encode(text);
    assert!(!had_errors, "测试数据必须能用 GBK 编码");
    bytes.into_owned()
}

#[gpui::test]
fn status_language_detection_highlights_extensionless_documents(cx: &mut TestAppContext) {
    use rove_base::Line;

    let fx = Fixture::new("{}");
    let cases = [
        ("package", r#"{"name":"rove"}"#, "json", "JSON", ".json"),
        ("project", "<project key='a'/>", "xml", "XML", ".xml"),
        (
            "pipeline",
            "name: sample\nsteps: build\nkind: test",
            "yaml",
            "YAML",
            ".yaml",
        ),
        (
            "build.script",
            "#!/usr/bin/env lua\nprint(1)",
            "lua",
            "Lua",
            ".lua",
        ),
    ];
    for (name, text, ..) in cases {
        fx.file(name, text);
    }
    let (view, cx) = fx.open(cx);
    for (name, _, language, label, suffix) in cases {
        open_file(&view, cx, name);
        assert_eq!(text_of(&view, cx, ids::LANGUAGE), label);
        view.read_with(cx, |v, _| {
            let opened = v.editor.active().current().and_then(Tab::opened).unwrap();
            assert_eq!(&*opened.document.metadata.language, language);
            // Lua's shebang is a language marker, and the second line contains code.
            let line = Line(u64::from(language == "lua"));
            let tokens = opened.syntax.as_ref().unwrap().tokens(line).unwrap();
            assert!(
                tokens
                    .iter()
                    .any(|token| token.scopes.iter().any(|scope| scope.ends_with(suffix))),
                "{name} had no {language} scopes on line {}",
                line.0
            );
        });
    }
}

#[gpui::test]
fn status_language_detection_honors_extensions_and_explicit_plaintext_associations(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::new(
        r#"{
        "files.associations": {"associated": "plaintext", "overridden.cs": "lua"},
        "workbench.editor.languageDetection": false,
        "workbench.editor.languageDetectionHints": {"untitledEditors": false},
        "workbench.editor.historyBasedLanguageDetection": true,
        "workbench.editor.preferHistoryBasedLanguageDetection": true
    }"#,
    );
    for name in [
        "with-extension.cs",
        "associated",
        "overridden.cs",
        "unknown",
    ] {
        fx.file(name, r#"{"detected":true}"#);
    }
    fx.file("run", "#!/bin/sh\nexit 0");
    assert!(fx.service.problems().is_empty());
    let (view, cx) = fx.open(cx);
    for (name, expected) in [
        ("with-extension.cs", "C#"),
        ("associated", "纯文本"),
        ("overridden.cs", "Lua"),
        ("run", "纯文本"),
        ("unknown", "JSON"),
    ] {
        open_file(&view, cx, name);
        assert_eq!(text_of(&view, cx, ids::LANGUAGE), expected, "{name}");
        view.read_with(cx, |v, _| {
            assert!(crate::shell::view::status_message_text(v).is_none())
        });
    }
}

#[gpui::test]
fn status_language_detection_can_be_invoked_and_its_feedback_expires(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file("forced.cs", r#"{"name":"rove"}"#);
    fx.file("no-language", "just text");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "forced.cs");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "C#");
    cx.simulate_keystrokes("shift-alt-d");
    cx.run_until_parked();
    refresh(cx);
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");

    open_file(&view, cx, "no-language");
    cx.simulate_keystrokes("shift-alt-d");
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| crate::shell::view::status_message_text(v))
            .as_deref(),
        Some("未能识别此文件的语言")
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(2999));
    cx.run_until_parked();
    assert!(view
        .read_with(cx, |v, _| crate::shell::view::status_message_text(v))
        .is_some());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    assert!(view
        .read_with(cx, |v, _| crate::shell::view::status_message_text(v))
        .is_none());
}

#[gpui::test]
fn status_language_detection_stops_after_an_untitled_document_is_manually_classified(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    cx.simulate_keystrokes("ctrl-n");
    cx.run_until_parked();
    refresh(cx);
    cx.simulate_input(r#"{"name":"rove"}"#);
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    refresh(cx);
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");

    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("<project/>");
    cx.run_until_parked();
    // While the automatic pass is pending, choosing the current language still locks it.
    click(&view, cx, ids::LANGUAGE);
    pick(&view, cx, "JSON");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    refresh(cx);
    assert_eq!(document_text(&view, cx), "<project/>");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");
    view.read_with(cx, |v, _| {
        let opened = v.editor.active().current().and_then(Tab::opened).unwrap();
        assert_eq!(&*opened.document.metadata.language, "json");
    });
}

#[gpui::test]
fn status_language_detection_clears_an_untitled_guess_when_the_content_changes(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::new(r#"{"editor.tabSize": 2, "[json]": {"editor.tabSize": 8}}"#);
    let (view, cx) = fx.open(cx);
    cx.simulate_keystrokes("ctrl-n");
    cx.run_until_parked();
    refresh(cx);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    for (source, expected, indent) in [
        (r#"{"enabled":true}"#, "JSON", "空格: 8"),
        ("#!/bin/sh\nexit 0", "纯文本", "空格: 2"),
    ] {
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(source);
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(150));
        cx.run_until_parked();
        refresh(cx);
        assert_eq!(text_of(&view, cx, ids::LANGUAGE), expected);
        assert_eq!(text_of(&view, cx, ids::INDENT), indent);
    }
}

#[gpui::test]
fn status_right_items_follow_vscode_order_and_text(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file("Assets/A.cs", "class A {}\n");
    let (view, cx) = fx.open(cx);
    // 没有活动编辑器：文件相关的条目全部隐藏（与 VS Code 一致）。
    assert_eq!(right_items(&view, cx), Vec::<(String, String)>::new());

    open_file(&view, cx, "Assets/A.cs");
    let items = right_items(&view, cx);
    let order: Vec<&str> = items.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        order,
        [
            ids::CURSOR,
            ids::INDENT,
            ids::ENCODING,
            ids::EOL,
            ids::LANGUAGE
        ],
        "可编辑的普通文件没有只读条目"
    );
    let texts: Vec<&str> = items.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts, ["行 1，列 1", "空格: 4", "UTF-8", "LF", "C#"]);
    // 悬停提示与点击命令都来自登记表。
    assert_eq!(tooltip_of(&view, cx, ids::CURSOR), "转到行/列");
    assert_eq!(
        entry(&view, cx, ids::LANGUAGE).unwrap().command.as_deref(),
        Some(ids::CHANGE_LANGUAGE_MODE)
    );
}

#[gpui::test]
fn status_cursor_item_follows_caret_and_selection(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file("Assets/A.cs", "class A {}\nvoid M() {}\n");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.update(cx, |c, cx| {
        c.set_selection(
            crate::code_view::Selection::caret(crate::code_view::selection::pos(1, 5)),
            None,
            cx,
        )
    });
    refresh(cx);
    assert_eq!(text_of(&view, cx, ids::CURSOR), "行 2，列 6");
    // 有选区时附加已选字符数。
    code.update(cx, |c, cx| {
        c.set_selection(
            crate::code_view::Selection::new(
                crate::code_view::selection::pos(1, 0),
                crate::code_view::selection::pos(1, 4),
            ),
            None,
            cx,
        )
    });
    refresh(cx);
    assert_eq!(text_of(&view, cx, ids::CURSOR), "行 2，列 5（已选择 4）");
}

#[gpui::test]
fn status_gbk_file_is_detected_and_reopens_with_another_encoding(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    // 真实的 GBK 文件：注释里的中文用 GBK 编码（Unity 项目里很常见）。
    let source = "// 中文注释，用来验证自动识别\nclass A {}\n";
    fx.file("Assets/A.cs", gbk(source));
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    assert_eq!(text_of(&view, cx, ids::ENCODING), "GBK");
    assert!(
        tooltip_of(&view, cx, ids::ENCODING).contains("自动识别"),
        "{}",
        tooltip_of(&view, cx, ids::ENCODING)
    );
    assert!(document_text(&view, cx).contains("中文注释"));

    // 点击 → 「通过编码重新打开」→ UTF-8：显示乱码，悬停提示不再说“自动识别”。
    click(&view, cx, ids::ENCODING);
    assert!(pick_open(&view, cx));
    assert_eq!(pick_rows(&view, cx), ["通过编码重新打开"]);
    pick(&view, cx, "通过编码重新打开");
    assert!(pick_open(&view, cx), "第二层列出候选编码");
    pick(&view, cx, "UTF-8");
    assert_eq!(text_of(&view, cx, ids::ENCODING), "UTF-8");
    assert!(!tooltip_of(&view, cx, ids::ENCODING).contains("自动识别"));
    assert!(
        document_text(&view, cx).contains('\u{fffd}'),
        "用 UTF-8 读 GBK 字节是乱码"
    );

    // 再切回 GBK：内容恢复正常。
    click(&view, cx, ids::ENCODING);
    pick(&view, cx, "通过编码重新打开");
    pick(&view, cx, "GBK");
    assert_eq!(text_of(&view, cx, ids::ENCODING), "GBK");
    assert!(document_text(&view, cx).contains("中文注释"));
}

/// 「通过编码重新打开」之后 #49 的编辑会话也必须换成新编码解出的文本：否则第一次编辑时
/// `run_edit` 会把会话里的旧快照换回视图，重新解码的正文被悄悄丢弃，保存还按旧编码写回。
#[gpui::test]
fn status_reopen_with_encoding_carries_into_edit_and_save(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let source = "// 中文注释，用来验证自动识别\nclass A {}\n";
    fx.file("Assets/A.cs", gbk(source));
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    assert!(
        code.read_with(cx, |c, _| c.is_editable()),
        "#49 的编辑会话已经挂上"
    );

    // 先故意换成 UTF-8（乱码），再编辑：会话拿到的必须是乱码的文本，不是 GBK 的旧快照。
    click(&view, cx, ids::ENCODING);
    pick(&view, cx, "通过编码重新打开");
    pick(&view, cx, "UTF-8");
    type_at_second_line(&view, cx, "X");
    let garbled = document_text(&view, cx);
    assert!(garbled.contains('\u{fffd}'), "编辑后仍是 UTF-8 解出的乱码");
    assert!(
        garbled.contains("Xclass A {}"),
        "编辑落在重新解码后的正文上"
    );
    assert!(!garbled.contains("中文注释"));

    // 再换回 GBK：正文恢复，编辑继续落在 GBK 解出的正文上（旧的乱码快照不会被换回来）。
    click(&view, cx, ids::ENCODING);
    pick(&view, cx, "通过编码重新打开");
    pick(&view, cx, "GBK");
    type_at_second_line(&view, cx, "Y");
    let edited = document_text(&view, cx);
    assert_eq!(edited, "// 中文注释，用来验证自动识别\nYclass A {}\n");
    assert!(!edited.contains('\u{fffd}'));

    // 保存：按重新打开时选的编码写回，不是旧编码。
    let action = crate::save::registry::action_for(crate::save::registry::SAVE).unwrap();
    cx.update(|window, cx| window.dispatch_action(action, cx));
    refresh(cx);
    let written = std::fs::read(fx.path("Assets/A.cs")).unwrap();
    assert!(
        std::str::from_utf8(&written).is_err(),
        "写回的是 GBK 字节，不是 UTF-8"
    );
    assert_eq!(written, gbk(&edited));
    assert_eq!(text_of(&view, cx, ids::ENCODING), "GBK");
}

/// 把光标放到第二行行首再输入（第一行是中文注释，避开它才好断言）。
fn type_at_second_line(view: &Entity<Workbench>, cx: &mut VisualTestContext, text: &str) {
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    code.update(cx, |c, cx| {
        c.set_selection(
            crate::code_view::Selection::caret(crate::code_view::selection::pos(1, 0)),
            None,
            cx,
        )
    });
    refresh(cx);
    cx.simulate_input(text);
    refresh(cx);
}

#[gpui::test]
fn status_mixed_line_endings_show_mixed_and_leave_the_file_untouched(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let bytes = b"class A {}\r\nvoid M() {}\nvoid N() {}\r\n".to_vec();
    fx.file("Assets/A.cs", &bytes);
    fx.file("Assets/B.cs", b"class B {}\r\n");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    assert_eq!(text_of(&view, cx, ids::EOL), "混合");
    assert!(tooltip_of(&view, cx, ids::EOL).contains("保持原样"));
    open_file(&view, cx, "Assets/B.cs");
    assert_eq!(text_of(&view, cx, ids::EOL), "CRLF");
    // 打开再关闭不改动文件（字节级比对）。
    view.update(cx, |v, _| {
        let group = v.editor.focused;
        let tabs: Vec<TabId> = v.editor.groups[&group].tabs.iter().map(|t| t.id).collect();
        for tab in tabs {
            v.editor.close_tab(group, tab);
        }
    });
    refresh(cx);
    assert_eq!(std::fs::read(fx.path("Assets/A.cs")).unwrap(), bytes);
    assert_eq!(right_items(&view, cx), Vec::<(String, String)>::new());
}

#[gpui::test]
fn status_huge_and_read_only_files_show_the_mark_with_reasons(cx: &mut TestAppContext) {
    // 超大文件阈值调小到 2 KB（真正的 64 MB 文件不适合进单元测试）。
    let fx = Fixture::new(r#"{ "rove.largeFile.threshold": 2048 }"#);
    fx.file("Logs/Editor.log", "line of log text\n".repeat(400));
    fx.file(
        "Library/PackageCache/com.unity.foo/Runtime/Foo.cs",
        "class Foo {}\n",
    );
    fx.file("Assets/A.cs", "class A {}\n");
    let (view, cx) = fx.open(cx);

    open_file(&view, cx, "Logs/Editor.log");
    assert_eq!(text_of(&view, cx, ids::READ_ONLY), "超大文件 · 只读");
    let tooltip = tooltip_of(&view, cx, ids::READ_ONLY);
    assert!(
        tooltip.contains("超大文件只能以只读方式打开。"),
        "{tooltip}"
    );
    assert!(tooltip.contains("语法高亮"), "{tooltip}");
    assert!(tooltip.contains("软换行"), "{tooltip}");
    // 只读是警告态，颜色来自登记过的 statusBarItem.warning* 键。
    assert_eq!(
        entry(&view, cx, ids::READ_ONLY).unwrap().kind,
        crate::shell::status::StatusKind::Warning
    );

    open_file(
        &view,
        cx,
        "Library/PackageCache/com.unity.foo/Runtime/Foo.cs",
    );
    assert_eq!(text_of(&view, cx, ids::READ_ONLY), "只读");
    assert!(tooltip_of(&view, cx, ids::READ_ONLY).contains("Unity 包缓存目录，修改会被覆盖。"));

    open_file(&view, cx, "Assets/A.cs");
    assert!(
        entry(&view, cx, ids::READ_ONLY).is_none(),
        "可写文件没有标记"
    );
}

#[gpui::test]
fn status_items_follow_tab_switches_within_one_frame_budget(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{ "workbench.editor.enablePreview": false }"#);
    fx.file("Assets/A.cs", "class A {}\n".repeat(200));
    fx.file("Assets/data.json", "{\r\n  \"a\": 1\r\n}\r\n");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    open_file(&view, cx, "Assets/data.json");
    assert_eq!(
        right_items(&view, cx)
            .iter()
            .map(|(_, t)| t.clone())
            .collect::<Vec<_>>(),
        ["行 1，列 1", "空格: 2", "UTF-8", "CRLF", "JSON"]
    );
    // 切回第一个标签：每一项都同步。
    view.update(cx, |v, _| v.editor.cycle_tab(false));
    refresh(cx);
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "C#");
    assert_eq!(text_of(&view, cx, ids::EOL), "LF");

    // 一次完整重算的耗时（强制让缓存失效）。机器负载较高时只看量级。
    let elapsed = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.status.invalidate();
            let start = Instant::now();
            v.sync_status(window, cx);
            start.elapsed()
        })
    });
    eprintln!("STATUS_SYNC_FULL_RECOMPUTE {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(16),
        "状态栏同步 {elapsed:?} 超过一帧预算"
    );
}

#[gpui::test]
fn status_language_picker_switches_an_asmdef_and_rehighlights(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file(
        "Assets/Game.asmdef",
        "{\n  \"name\": \"Game\",\n  \"references\": []\n}\n",
    );
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/Game.asmdef");
    // `.asmdef` 默认就是 JSON（#12 的扩展名表）。
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");
    assert!(highlighted(&view, cx), "JSON 已高亮");

    // 切成纯文本：高亮消失。
    click(&view, cx, ids::LANGUAGE);
    assert!(pick_open(&view, cx));
    assert_eq!(pick_rows(&view, cx)[0], "JSON", "当前语言排在最前");
    pick(&view, cx, "纯文本");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "纯文本");
    assert!(!highlighted(&view, cx), "纯文本没有语法着色");

    // 切回 JSON：立即重新高亮。
    click(&view, cx, ids::LANGUAGE);
    pick(&view, cx, "JSON");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");
    assert!(highlighted(&view, cx), "切回 JSON 后重新着色");
}

#[gpui::test]
fn status_language_picker_replaces_structure_diagnostics_without_editing(cx: &mut TestAppContext) {
    use crate::explorer::decorations::DecorationProvider;
    use rove_docview::Structure;

    let fx = Fixture::new("{}");
    fx.file("Assets/Other.json", r#"{"value": [ }"#);
    fx.file(
        "Assets/Wrong.json",
        "<scene23 kind=\"suffix\"><flag enabled=\"true\"/></scene23>\r\n",
    );
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/Other.json");
    open_file(&view, cx, "Assets/Wrong.json");

    let wrong = WorkspacePath::new("Assets/Wrong.json").unwrap();
    let other = WorkspacePath::new("Assets/Other.json").unwrap();
    let wrong_resource = Resource::Workspace(wrong.clone());
    let other_resource = Resource::Workspace(other.clone());
    let (id, version) = view.read_with(cx, |v, cx| {
        let (_, document, _) = v.focused_text().unwrap();
        let explorer = v.explorer.read(cx);
        for (resource, path) in [(&wrong_resource, &wrong), (&other_resource, &other)] {
            assert!(v
                .listed_problem_positions(cx)
                .iter()
                .any(|(r, _)| r == resource));
            assert!(explorer.problems().decorate(path, false).is_some());
        }
        (document.id, document.text.version())
    });
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "JSON");
    let (old_request, old_completion, old_node) = view.read_with(cx, |v, _| {
        let request = v.structured.path_request.expect("JSON cursor path request");
        let completion = v.structured.path_cancel.clone().unwrap();
        let snapshot = &v.structured.documents[&id].snapshot;
        let node = snapshot.node_at(request.2, &completion).unwrap();
        (request, completion, node)
    });

    click(&view, cx, ids::LANGUAGE);
    pick(&view, cx, "XML");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "XML");
    assert!(highlighted(&view, cx));
    for _ in 0..4 {
        refresh(cx);
    }
    view.read_with(cx, |v, cx| {
        let (_, document, _) = v.focused_text().unwrap();
        assert_eq!((document.id, document.text.version()), (id, version));
        let problems = v.listed_problem_positions(cx);
        assert!(
            !problems.is_empty() && problems.iter().all(|(r, _)| r == &other_resource),
            "only the other document may retain problems: {problems:?}"
        );
        let explorer = v.explorer.read(cx);
        assert!(explorer.problems().decorate(&wrong, false).is_none());
        assert!(explorer.problems().decorate(&other, false).is_some());
        let entry = v
            .structured
            .documents
            .get(&id)
            .expect("reparsed XML structure");
        assert!(entry
            .snapshot
            .roots()
            .unwrap()
            .iter()
            .any(|node| node.symbol.name.as_ref() == "scene23"));
    });

    view.update(cx, |v, cx| {
        assert_eq!(v.structured.path_request, Some(old_request));
        let xml_path = v.structured.path.clone().expect("active XML cursor path");
        assert_ne!(old_node.as_ref().map(|node| &node.path), Some(&xml_path.3));
        v.finish_structured_cursor_path(old_request, old_node, &old_completion, cx);
        assert_eq!(v.structured.path, Some(xml_path));
    });

    click(&view, cx, ids::LANGUAGE);
    pick(&view, cx, "JSON");
    refresh(cx);
    view.read_with(cx, |v, cx| {
        assert!(v
            .listed_problem_positions(cx)
            .iter()
            .any(|(r, _)| r == &wrong_resource));
        assert!(v
            .explorer
            .read(cx)
            .problems()
            .decorate(&wrong, false)
            .is_some());
    });
}

#[gpui::test]
fn status_language_switch_discards_problem_marks_before_the_next_frame(cx: &mut TestAppContext) {
    use crate::code_view::{LayerId, TextDecoration};

    let fx = Fixture::new("{}");
    fx.file("Wrong.json", "<scene23>\n  <flag>\n</scene23>\r\n");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Wrong.json");
    let json_problems = view.update(cx, |v, cx| {
        let (group, document, _) = v.focused_text().unwrap();
        let slot = &v.views[&group].primary;
        assert!(slot.structured_mark.is_some());
        assert!(slot
            .code
            .read(cx)
            .merged_decorations(0)
            .unwrap()
            .runs
            .iter()
            .any(|run| matches!(run.style.underline, Some(TextDecoration::Wavy(_)))));
        let problems = v.listed_problem_positions(cx);
        assert!(!problems.is_empty());

        v.set_language_mode(&document, "xml".into(), cx);
        let slot = &v.views[&group].primary;
        assert!(slot.structured_mark.is_none());
        assert!(
            !slot.code.update(cx, |code, cx| {
                code.remove_decorations(&LayerId("structure-problems".into()), cx)
            }),
            "the old decoration provider must already be gone"
        );
        problems
    });

    refresh(cx);
    view.read_with(cx, |v, cx| {
        let (group, _, _) = v.focused_text().unwrap();
        assert!(v.views[&group].primary.structured_mark.is_some());
        let xml_problems = v.listed_problem_positions(cx);
        assert!(!xml_problems.is_empty());
        assert_ne!(xml_problems, json_problems);
    });
}

#[gpui::test]
fn status_shaderlab_opens_with_outer_and_embedded_highlights(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file(
        "Assets/Fixture.shader",
        "Shader \"Fixture\" {\nSubShader {\nHLSLINCLUDE\nfloat4 shade() { return 1; }\nENDHLSL\n}\n}\n",
    );
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/Fixture.shader");
    assert_eq!(text_of(&view, cx, ids::LANGUAGE), "ShaderLab");

    view.read_with(cx, |v, cx| {
        let snapshot = v
            .code_view()
            .read(cx)
            .syntax_snapshot()
            .expect("syntax snapshot");
        for (line, expected) in [
            (0, "storage.type.structure.shaderlab"),
            (3, "storage.type.basic.hlsl"),
        ] {
            assert!(
                snapshot
                    .tokens(Line(line))
                    .unwrap()
                    .iter()
                    .any(|token| { token.scopes.iter().any(|scope| scope.as_ref() == expected) }),
                "{expected}"
            );
        }
    });
}

/// 活动标签的语法快照里有没有 token（语言模式切换后的重新高亮）。
fn highlighted(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    refresh(cx);
    view.read_with(cx, |v, _| {
        let Some(syntax) = v
            .editor
            .active()
            .current()
            .and_then(Tab::opened)
            .and_then(|o| o.syntax.clone())
        else {
            return false;
        };
        (0..4).any(|line| {
            syntax
                .tokens(Line(line))
                .is_ok_and(|tokens| !tokens.is_empty())
        })
    })
}

#[gpui::test]
fn status_indent_picker_changes_this_files_indentation(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    fx.file("Assets/A.cs", "class A {\n\tvoid M() {\n\t}\n}\n");
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/A.cs");
    // 文件用制表符缩进：`editor.detectIndentation` 默认开启，条目显示制表符。
    assert_eq!(text_of(&view, cx, ids::INDENT), "制表符长度: 4");
    assert!(tooltip_of(&view, cx, ids::INDENT).contains("检测"));

    click(&view, cx, ids::INDENT);
    assert_eq!(
        pick_rows(&view, cx),
        [
            "使用空格缩进",
            "使用制表符缩进",
            "从内容中检测缩进",
            // 改写文件内容的两项走 #46 的编辑核心，只在可编辑的文件上出现。
            "将缩进转换为空格",
            "将缩进转换为制表符"
        ]
    );
    pick(&view, cx, "使用空格缩进");
    assert!(pick_open(&view, cx), "接着选缩进宽度");
    pick(&view, cx, "2");
    assert_eq!(text_of(&view, cx, ids::INDENT), "空格: 2");
    // 制表位宽度同步到代码视图。
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.read_with(cx, |c, _| assert_eq!(c.options().tab_size, 2));

    // 「从内容中检测缩进」回到文件本身的缩进。
    click(&view, cx, ids::INDENT);
    pick(&view, cx, "从内容中检测缩进");
    assert_eq!(text_of(&view, cx, ids::INDENT), "制表符长度: 4");
}

// --------------------------------------------------------------- 真实 Unity 项目

/// 在中型 Unity 项目里找一个真实的非 UTF-8（需要自动识别编码）的 `.cs` 文件。
/// 目录遍历有预算上限，跳过 `Library` / `Temp` / `obj` / `Logs` / `.git`。
fn find_non_utf8_source(root: &std::path::Path) -> Option<PathBuf> {
    // 这类文件不一定在 `Assets` 下（也可能在工具或归档目录里），所以从项目根开始走；
    // 目录项预算兜底，避免在超大项目上一直扫下去。
    let mut budget = 150_000usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget == 0 {
                return None;
            }
            budget -= 1;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy().into_owned();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !matches!(&*name, "Library" | "Temp" | "obj" | "Logs" | ".git") {
                    stack.push(path);
                }
                continue;
            }
            if !name.ends_with(".cs") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            // 非法 UTF-8 的文本文件 = 需要自动识别编码的那一类（Unity 项目里通常是 GBK）。
            if !bytes.is_empty() && std::str::from_utf8(&bytes).is_err() {
                return Some(path);
            }
        }
    }
    None
}

/// 验收口径：真实 Unity 项目里的 GBK 源码文件。未设置环境变量时跳过（AGENTS.md §8）；
/// 项目里没有这类文件时也跳过并说明原因。文件路径不写进仓库，只把内容复制到临时工作区。
#[gpui::test]
fn status_encoding_on_a_real_unity_source_file(cx: &mut TestAppContext) {
    let project =
        rove_test_support::require_unity_project!(rove_test_support::UnityProject::Medium);
    let Some(source) = find_non_utf8_source(&project) else {
        eprintln!("已跳过：中型 Unity 项目里没有找到非 UTF-8 的 .cs 文件");
        return;
    };
    let bytes = std::fs::read(&source).unwrap();
    let fx = Fixture::new("{}");
    fx.file("Assets/Real.cs", &bytes);
    let (view, cx) = fx.open(cx);
    open_file(&view, cx, "Assets/Real.cs");
    let encoding = text_of(&view, cx, ids::ENCODING);
    eprintln!("真实 Unity 源码文件的编码识别结果：{encoding}");
    assert_ne!(encoding, "UTF-8", "非法 UTF-8 的文件会被自动识别成别的编码");
    assert!(
        tooltip_of(&view, cx, ids::ENCODING).contains("自动识别"),
        "{}",
        tooltip_of(&view, cx, ids::ENCODING)
    );
    let original = document_text(&view, cx);
    assert!(
        !original.contains('\u{fffd}'),
        "按识别出的编码读出来不是乱码"
    );

    // 通过编码重新打开 → UTF-8：显示乱码；再切回去：恢复原样。
    click(&view, cx, ids::ENCODING);
    pick(&view, cx, "通过编码重新打开");
    pick(&view, cx, "UTF-8");
    assert_eq!(text_of(&view, cx, ids::ENCODING), "UTF-8");
    assert!(document_text(&view, cx).contains('\u{fffd}'));
    click(&view, cx, ids::ENCODING);
    pick(&view, cx, "通过编码重新打开");
    pick(&view, cx, &encoding);
    assert_eq!(text_of(&view, cx, ids::ENCODING), encoding);
    assert_eq!(document_text(&view, cx), original);
}

#[gpui::test]
fn same_language_windows_share_the_catalog(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{"rove.locale":"zh-cn"}"#);
    let (first, _) = fx.open(cx);
    let (second, _) = fx.open(cx);
    let a = first.read_with(cx, |v, _| v.strings.clone());
    let b = second.read_with(cx, |v, _| v.strings.clone());
    assert!(Arc::ptr_eq(&a, &b));
}

#[gpui::test]
fn locale_command_switches_an_empty_window_and_preserves_user_files(cx: &mut TestAppContext) {
    let fx = Fixture::new("{\n    // untouched\n    \"editor.fontSize\": 14\n}\n");
    let argv = fx._user.path().join("argv.json");
    std::fs::write(&argv, r#"{"locale":"zh-cn"}"#).unwrap();
    let before = std::fs::metadata(&argv).unwrap().modified().unwrap();
    let (view, cx) = fx.open(cx);
    view.update(cx, |v, cx| {
        v.status_command(ids::CONFIGURE_LOCALE, &Value::Null, cx)
    });
    refresh(cx);
    pick(&view, cx, "English");
    refresh(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.label("workbench.explorer", &[])),
        "Explorer"
    );
    view.read_with(cx, |v, _| {
        for (key, label) in [
            ("menu.problems", "Problems"),
            ("save.action.overwrite", "Overwrite"),
            ("view.outline", "Outline"),
            ("notifications.center", "Notifications"),
            ("index.status.ready", "$(check) C#"),
            ("view.search", "Search"),
        ] {
            assert_eq!(v.label(key, &[]), label);
        }
        assert_eq!(
            v.label("search.summary.one.single", &[("matches", "1".to_owned())]),
            "1 result in 1 file"
        );
        assert_eq!(
            v.label(
                "search.summary",
                &[("matches", "3".to_owned()), ("files", "2".to_owned())]
            ),
            "3 results in 2 files"
        );
    });
    let settings = std::fs::read_to_string(fx._user.path().join("settings.json")).unwrap();
    assert!(
        settings.contains("    // untouched\n    \"editor.fontSize\": 14"),
        "{settings}"
    );
    assert!(settings.contains("\"rove.locale\"") && settings.contains("\"en\""));
    assert_eq!(
        std::fs::read_to_string(&argv).unwrap(),
        r#"{"locale":"zh-cn"}"#
    );
    assert_eq!(
        std::fs::metadata(&argv).unwrap().modified().unwrap(),
        before
    );
}

#[gpui::test]
fn unicode_readonly_status_and_settings(cx: &mut TestAppContext) {
    let path = "Library/PackageCache/com.unity.foo/Runtime/Foo.cs";
    let source = "// 中文 e\u{301}\t\u{202e}x\u{200b}а\u{2028}\r\n";
    for enabled in [true, false] {
        let fx = Fixture::new(if enabled {
            "{}"
        } else {
            r#"{"editor.unicodeHighlight.invisibleCharacters":false,"editor.unicodeHighlight.ambiguousCharacters":false,"editor.unusualLineTerminators":"off"}"#
        });
        fx.file(path, source);
        let (view, cx) = fx.open(cx);
        open_file(&view, cx, path);
        assert_eq!(text_of(&view, cx, ids::READ_ONLY), "只读");
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        for (ch, expected) in [
            ('中', ""),
            ('e', ""),
            ('\t', ""),
            ('\u{202e}', "双向控制字符 U+202E"),
            ('\u{200b}', "不可见字符 U+200B"),
            ('а', "易混淆字符 U+0430"),
            ('\u{2028}', "异常行终止符 U+2028"),
        ] {
            let col = source.find(ch).unwrap() as u64;
            code.update(cx, |c, cx| {
                c.set_selection(
                    crate::code_view::Selection::caret(crate::code_view::selection::pos(0, col)),
                    None,
                    cx,
                )
            });
            refresh(cx);
            let text = text_of(&view, cx, ids::CURSOR);
            if enabled && !expected.is_empty() {
                assert!(text.contains(expected), "{ch:?}: {text}");
            } else {
                assert!(!text.contains("U+"), "{ch:?}: {text}");
            }
        }
        assert_eq!(std::fs::read(fx.path(path)).unwrap(), source.as_bytes());
    }
}
