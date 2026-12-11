//! #29 入口集成测试（真实 GPUI 测试窗口 + 测试后端；GPUI 测试窗口没有 HWND，真实 WebView2 由
//! `examples/markdown_probe.rs` 验收）：打开 `.md` → 预览模式（实例按需创建、渲染请求带 data-line）→
//! `ctrl+shift+v` 切到源码 → 再切回预览；`ctrl+k v` 并排；标题栏按钮；用户的 `workbench.editorAssociations`；
//! 搜索结果打开源码；没有运行时；远程资源始终拦截；主题切换不重建；弹出层隐藏；空闲回收；双击定位；
//! 双向滚动同步。
use super::*;
use crate::code_view::{selection::pos, ScrollPosition};
use crate::editors::settings::is_markdown_preview;
use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext};
use rove_config::{SettingsOptions, SettingsService};

const DOC: &str = "# 标题\n\n第一段。\n\n![远程](https://example.com/a.png)\n\n```mermaid\ngraph TD; A-->B\n```\n\n$E=mc^2$\n";

struct Fixture {
    user: tempfile::TempDir,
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
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("README.md"), DOC).unwrap();
        let long: String = (0..2400).map(|i| format!("段落 {i}\n\n")).collect();
        std::fs::write(folder.path().join("Long.md"), long).unwrap();
        std::fs::write(folder.path().join("Other.md"), "# Other\n").unwrap();
        Self {
            user,
            folder,
            service,
        }
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workbench>, &'a mut VisualTestContext) {
        let root: PathBuf = self.folder.path().into();
        let settings: Arc<dyn Settings> = self.service.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = EditorSettings::read(&*settings).unwrap();
            Workbench::build(
                root,
                Instant::now(),
                LayoutStore::disabled(),
                settings,
                editor,
                cx,
            )
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn change(&self, settings_json: &str, cx: &mut VisualTestContext) {
        std::fs::write(self.user.path().join("settings.json"), settings_json).unwrap();
        self.service.reload();
        cx.run_until_parked();
    }
}

fn open(view: &Entity<Workbench>, path: &str, options: OpenOptions, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                Resource::Workspace(WorkspacePath::new(path).unwrap()),
                options,
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    settle(cx);
}

fn explorer() -> OpenOptions {
    OpenOptions {
        source: OpenSource::Explorer,
        ..Default::default()
    }
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
    }
    cx.run_until_parked();
}

fn active_kind(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> (String, bool) {
    view.read_with(cx, |v, _| {
        let tab = v.editor.active().current().unwrap();
        let path = match &tab.resource {
            Resource::Workspace(p) => p.as_str().to_string(),
            other => format!("{other:?}"),
        };
        (path, is_markdown_preview(&tab.kind))
    })
}

fn renders(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<serde_json::Value> {
    view.read_with(cx, |v, _| {
        v.markdown
            .fake
            .borrow()
            .posted
            .iter()
            .filter(|m| m["type"] == "render")
            .cloned()
            .collect()
    })
}

fn focus_editor(view: &Entity<Workbench>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let v = view.read(cx);
        v.focus_group_code(v.editor.focused, window, cx);
    });
    settle(cx);
}

/// 入口：打开 `.md` → 预览（第一次打开才创建实例）→ `ctrl+shift+v` 源码 → 再切回预览。
#[gpui::test]
fn opening_markdown_shows_preview_and_toggles_to_source(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{"workbench.editorAssociations": {"*.txt": "default"}}"#);
    let (view, cx) = fx.open(cx);
    // 冷启动后、第一次打开预览之前，进程里没有实例。
    view.read_with(cx, |v, _| {
        assert_eq!(v.markdown.fake.borrow().created, 0);
        assert_eq!(v.markdown_snapshot().lifecycle, Some("absent"));
    });
    open(&view, "README.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), true));
    let snapshot = view.read_with(cx, |v, _| v.markdown_snapshot());
    assert_eq!(snapshot.lifecycle, Some("alive"));
    assert!(snapshot.ready && snapshot.rendered, "{snapshot:?}");
    assert!(snapshot.visible);
    view.read_with(cx, |v, _| {
        let log = v.markdown.fake.borrow();
        assert_eq!(log.created, 1);
        // 主题先于正文推送。
        assert_eq!(log.posted[0]["type"], "theme");
        assert!(log.layout.flatten().is_some(), "实例放在预览区域上");
    });
    let render = renders(&view, cx).pop().unwrap();
    let html = render["html"].as_str().unwrap();
    assert!(html.contains("data-line=\"0\""));
    assert!(html.contains("class=\"code-line mermaid\""));
    assert!(html.contains("rove-math"));
    // 远程图片被阻止，提示条显示数量。
    assert_eq!(snapshot.remote, 1);
    view.read_with(cx, |v, _| {
        let bars = v.shell.feedback.all_editor_bars();
        assert_eq!(bars.len(), 1);
        assert_eq!(
            v.label(&bars[0].message.key, &[("count", "1".into())]),
            "已阻止 1 个远程资源。"
        );
    });
    // 预览获得焦点（键位上下文 activeCustomEditorId），Ctrl+Shift+V 切到源码。
    cx.update(|window, cx| {
        let focus = view.read(cx).markdown.focus.clone().unwrap();
        window.focus(&focus);
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        v.markdown
            .sender_for_test()
            .try_send(crate::markdown::backend::BackendEvent::Key(
                gpui::Keystroke::parse("ctrl-shift-v").unwrap(),
            ))
            .unwrap();
    });
    settle(cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
    view.read_with(cx, |v, _| assert!(!v.markdown_snapshot().visible));
    cx.simulate_input("已编辑");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.editor.active().current().unwrap().dirty)
    });
    // 源码里再按一次切回预览（when：editorFocus && resourceLangId == markdown），实例复用。
    cx.simulate_keystrokes("ctrl-shift-v");
    settle(cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), true));
    view.read_with(cx, |v, _| assert_eq!(v.markdown.fake.borrow().created, 1));
}

#[gpui::test]
fn markdown_source_keeps_line_starts_inside_the_wrapped_viewport(cx: &mut TestAppContext) {
    let fx = Fixture::new(
        r#"{
            "workbench.editorAssociations": { "*.md": "default" },
            "[markdown]": { "editor.wordWrap": "off" },
            "editor.wrappingIndent": "none",
            "editor.stickyScroll.enabled": true,
            "editor.stickyScroll.scrollWithEditor": true,
            "editor.scrollBeyondLastColumn": 0
        }"#,
    );
    let body = "正文 English ".repeat(80);
    let text = format!(
        "# 顶层 {}\n\n## 子节 {}\n\n{}{body}\n",
        "Heading 标题 ".repeat(20),
        "Section 小节 ".repeat(20),
        "短段落 Paragraph.\n\n".repeat(15),
    );
    let body_line = text.lines().count() as u64 - 1;
    std::fs::write(fx.folder.path().join("Mixed.md"), &text).unwrap();
    let (view, cx) = fx.open(cx);
    cx.simulate_resize(gpui::size(px(960.0), px(540.0)));
    open(&view, "Mixed.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("Mixed.md".into(), false));
    focus_editor(&view, cx);

    let code = view.read_with(cx, |v, _| v.code_view().clone());
    let first = pos(body_line, 0);
    let end = pos(body_line, body.len() as u64);
    code.update(cx, |c, cx| {
        c.set_scroll_position(
            ScrollPosition {
                top: (body_line - 4) as f64,
                x: 0.0,
            },
            false,
            cx,
        );
    });
    settle(cx);
    // 更换回同一文档时行缓存和宽度会重置，但整形结果仍可复用。
    cx.update(|window, cx| {
        code.update(cx, |c, cx| {
            c.ensure_line_now(body_line, window);
            let text = c.text().cloned();
            c.set_text(text, true, cx);
            c.ensure_line_now(body_line, window);
        });
    });
    settle(cx);
    let left = code.update(cx, |c, _| c.point_for_position(first)).unwrap();
    let group = view.read_with(cx, |v, _| v.editor.focused);
    let pane_id = format!("editor-body-{}", group.0);
    let pane_selector: &'static str = Box::leak(pane_id.into_boxed_str());
    let wheel = |cx: &mut VisualTestContext, dx| {
        let pane = cx.debug_bounds(pane_selector).unwrap();
        cx.simulate_event(ScrollWheelEvent {
            position: pane.center(),
            delta: ScrollDelta::Pixels(point(px(dx), px(0.0))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        settle(cx);
    };
    code.read_with(cx, |c, _| {
        let headers: Vec<_> = c.sticky_lines().iter().map(|header| header.line).collect();
        assert_eq!(headers, [0, 2], "两级标题都应当固定在正文上方");
        assert_eq!(c.sticky_content_offset(), 0.0);
        assert!(!c.word_wrap_enabled());
        let metrics = c.metrics().unwrap();
        assert!(metrics.max_x() > 0.0, "无水平滚动范围：{metrics:?}");
    });

    // 不换行时，可以从行首横向滚到行尾，再回到同一个行首。
    wheel(cx, -10_000.0);
    let right = code.update(cx, |c, _| c.point_for_position(end)).unwrap();
    code.read_with(cx, |c, _| {
        let x = c.scroll_position().x;
        let viewport = c.viewport().unwrap();
        assert!(x > 0.0, "正文内的滚轮须横滚：{viewport:?}");
        assert_eq!(c.sticky_content_offset(), x as f32);
        let text_right = left.x + px(viewport.width);
        assert!(right.x > left.x && right.x <= text_right + px(1.0));
    });
    wheel(cx, 10_000.0);
    assert_eq!(
        code.update(cx, |c, _| c.point_for_position(first)),
        Some(left)
    );
    code.read_with(cx, |c, _| assert_eq!(c.sticky_content_offset(), 0.0));

    // 从横滚后的状态切换软换行。换行后再次横滚，正文和标题都应该保持在左缘。
    wheel(cx, -10_000.0);
    cx.simulate_keystrokes("alt-z");
    settle(cx);
    assert!(code.read_with(cx, |c, _| c.word_wrap_enabled()));
    let (start, continuation, after_wrap) = code.update(cx, |c, _| {
        let breaks = c.line_breaks(body_line);
        let continuation = pos(body_line, u64::from(breaks[0]));
        (
            c.point_for_position(first).unwrap(),
            continuation,
            c.point_for_position(continuation).unwrap(),
        )
    });
    assert_eq!(start.x, left.x);
    assert_eq!(after_wrap.x, left.x);
    assert!(after_wrap.y > start.y);
    wheel(cx, -10_000.0);
    code.update(cx, |c, _| {
        assert_eq!(c.scroll_position().x, 0.0);
        assert_eq!(c.sticky_content_offset(), 0.0);
        assert_eq!(c.point_for_position(first), Some(start));
        assert_eq!(c.point_for_position(continuation), Some(after_wrap));
        assert_eq!(
            c.position_for_point(point(after_wrap.x, after_wrap.y + px(1.0))),
            Some(continuation)
        );
    });
}

fn open_from_quick_access(view: &Entity<Workbench>, input: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.focus(&view.read(cx).focus));
    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_input(input);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    settle(cx);
}

#[gpui::test]
fn quick_open_uses_markdown_preview_unless_a_position_is_requested(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{"workbench.editorAssociations": {}}"#);
    let (view, cx) = fx.open(cx);

    open_from_quick_access(&view, "README.md", cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), true));
    let snapshot = view.read_with(cx, |v, _| v.markdown_snapshot());
    assert!(
        snapshot.ready && snapshot.rendered && snapshot.visible,
        "{snapshot:?}"
    );

    open_from_quick_access(&view, "README.md:1:2", cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
    view.read_with(cx, |v, _| {
        let cursor = v.editor.active().current().unwrap().view.cursor;
        assert_eq!(cursor, pos(0, 1));
    });
}

#[gpui::test]
fn switching_to_markdown_preview_reveals_its_workspace_file(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                Resource::File(fx.folder.path().join("Other.md")),
                OpenOptions {
                    preview_tab: false,
                    ..Default::default()
                },
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    settle(cx);
    let (group, preview) = view.read_with(cx, |v, _| {
        let tab = v.editor.active().current().unwrap();
        assert!(is_markdown_preview(&tab.kind));
        (v.editor.focused, tab.id)
    });
    open(&view, "README.md", explorer(), cx);
    let selected =
        |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.explorer.read(cx).selected(cx));
    assert_eq!(selected(cx), ["README.md"]);

    let selector = format!("editor-tab-{}-{preview}", group.0);
    let tab = cx
        .update(|window, _| window.debug_painted_bounds(&selector))
        .unwrap();
    cx.simulate_click(tab.center(), Modifiers::default());
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.editor.active().active, Some(preview));
        assert!(v.markdown_snapshot().visible);
    });
    assert_eq!(selected(cx), ["Other.md"]);
}

#[gpui::test]
fn a_markdown_preview_opened_before_the_file_tree_is_revealed_when_it_attaches(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    let workspace = view.update(cx, |v, cx| {
        v.explorer
            .update(cx, |tree, cx| tree.set_workspace(None, cx));
        v.workspace.clone().unwrap()
    });
    open(&view, "README.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), true));
    view.update(cx, |v, cx| v.show_workspace(&workspace, cx));
    settle(cx);

    view.read_with(cx, |v, cx| {
        assert_eq!(v.explorer.read(cx).selected(cx), ["README.md"]);
    });
}

/// `ctrl+k v`：源码旁边并排打开预览；标题栏按钮切换。
#[gpui::test]
fn preview_to_side_and_title_button(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{ "workbench.editorAssociations": { "*.md": "default" } }"#);
    let (view, cx) = fx.open(cx);
    open_from_quick_access(&view, "Other.md", cx);
    assert_eq!(active_kind(&view, cx), ("Other.md".into(), false));
    // 用户设置了 editorAssociations：以用户设置为准，双击文件树打开源码。
    open(&view, "README.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
    view.read_with(cx, |v, _| assert_eq!(v.markdown.fake.borrow().created, 0));
    focus_editor(&view, cx);
    cx.simulate_keystrokes("ctrl-k v");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.editor.groups.len(), 2, "并排打开");
        let previews = v
            .editor
            .groups
            .values()
            .filter(|g| g.current().is_some_and(|t| is_markdown_preview(&t.kind)))
            .count();
        assert_eq!(previews, 1);
        assert_eq!(v.markdown.fake.borrow().created, 1);
    });
    // 标题栏按钮：源码组显示“显示预览”，预览组显示“显示源码”。
    view.read_with(cx, |v, _| {
        for id in [
            crate::markdown::registry::TITLE_SHOW_SOURCE,
            crate::markdown::registry::TITLE_SHOW_PREVIEW,
        ] {
            let entry = v
                .shell
                .contributions
                .get(id)
                .expect("registered Markdown title action");
            assert!(matches!(
                entry.placement,
                crate::contributions::Placement::EditorTitle
            ));
        }
    });
    let preview_group = view.read_with(cx, |v, _| {
        *v.editor
            .groups
            .iter()
            .find(|(_, g)| g.current().is_some_and(|t| is_markdown_preview(&t.kind)))
            .unwrap()
            .0
    });
    view.update(cx, |v, cx| {
        v.editor.focus(preview_group);
        v.command(crate::markdown::registry::TOGGLE_PREVIEW, cx);
    });
    settle(cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
}

/// 搜索结果、跳转（带位置）打开 `.md` 时是源码并定位到匹配行。
#[gpui::test]
fn located_opens_show_source(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(
        &view,
        "README.md",
        OpenOptions {
            source: OpenSource::Search,
            location: Some(rove_base::Position {
                line: Line(2),
                column: rove_base::Utf8Column(0),
            }),
            ..Default::default()
        },
        cx,
    );
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.editor.active().current().unwrap().view.cursor.line,
            Line(2)
        );
        assert_eq!(v.markdown.fake.borrow().created, 0);
    });
}

/// 没有 WebView2 运行时：`.md` 改为源码，只通知一次，带官方下载页按钮，没有任何下载。
#[gpui::test]
fn missing_runtime_falls_back_to_source_once(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    view.update(cx, |v, _| {
        let sender = v.markdown.sender_for_test();
        let log = v.markdown.fake.clone();
        v.markdown
            .replace_backend(Box::new(crate::markdown::backend::FakeBackend::new(
                sender, log, true,
            )));
    });
    open(&view, "README.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("README.md".into(), false));
    open(&view, "Other.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("Other.md".into(), false));
    view.read_with(cx, |v, _| {
        let notes = v.shell.feedback.notifications();
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].key.as_ref(),
            crate::markdown::registry::RUNTIME_MISSING
        );
        assert_eq!(notes[0].count, 1, "只弹一次");
        assert_eq!(
            notes[0].actions[0].id.as_ref(),
            crate::markdown::registry::ACTION_DOWNLOAD_PAGE
        );
        assert!(v.markdown_snapshot().runtime_missing);
    });
}

#[gpui::test]
fn runtime_failure_keeps_the_selected_source_tab_and_its_focus(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    std::fs::write(fx.folder.path().join("active.txt"), "existing source\n").unwrap();
    let (view, cx) = fx.open(cx);
    for path in ["README.md", "Other.md", "active.txt"] {
        open(
            &view,
            path,
            OpenOptions {
                preview_tab: false,
                ..explorer()
            },
            cx,
        );
    }
    focus_editor(&view, cx);
    let (group, active, sender) = view.read_with(cx, |v, _| {
        assert_eq!(v.editor.active().tabs.len(), 3);
        (
            v.editor.focused,
            v.editor.active().active,
            v.markdown.sender_for_test(),
        )
    });
    sender
        .try_send(crate::markdown::backend::BackendEvent::RuntimeMissing(
            "test".into(),
        ))
        .unwrap();
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.editor.focused, group);
        assert_eq!(v.editor.active().active, active);
        assert!(v
            .editor
            .active()
            .tabs
            .iter()
            .all(|t| !is_markdown_preview(&t.kind)));
    });
    assert_eq!(active_kind(&view, cx), ("active.txt".into(), false));
    cx.simulate_input("继续编辑");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.editor.active().current().unwrap().dirty)
    });
}

#[gpui::test]
fn runtime_failure_transfers_focused_preview_to_its_source(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "Other.md", explorer(), cx);
    let sender = view.read_with(cx, |v, _| v.markdown.sender_for_test());
    sender
        .try_send(crate::markdown::backend::BackendEvent::Focus(true))
        .unwrap();
    settle(cx);
    sender
        .try_send(crate::markdown::backend::BackendEvent::RuntimeMissing(
            "test".into(),
        ))
        .unwrap();
    settle(cx);
    assert_eq!(active_kind(&view, cx), ("Other.md".into(), false));
    cx.simulate_input("继续编辑");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.editor.active().current().unwrap().dirty)
    });
}

/// 旧版设置为 true 时，资源仍只来自本地，提示条没有放行动作。
#[gpui::test]
fn legacy_remote_setting_keeps_preview_offline(cx: &mut TestAppContext) {
    let fx = Fixture::new(
        r#"{ "rove.markdown.allowRemoteResources": true,
             "markdown.styles": ["https://example.com/remote.css", "local.css"] }"#,
    );
    std::fs::write(
        fx.folder.path().join("README.md"),
        format!(
            "{DOC}\n![本地](local.png)\n\n<video src=\"https://example.com/video.mp4\"></video>\n"
        ),
    )
    .unwrap();
    let (view, cx) = fx.open(cx);
    open(&view, "README.md", explorer(), cx);
    let all = renders(&view, cx);
    let render = all.last().unwrap();
    let html = render["html"].as_str().unwrap();
    assert!(!html.contains("example.com"));
    assert!(html.contains("rove-file.local"));
    assert!(html.contains("blocked-image.svg"));
    assert!(html.contains("mermaid"));
    assert!(html.contains("rove-math"));
    let styles = render["styles"].as_array().unwrap();
    assert_eq!(styles.len(), 1);
    assert!(styles[0].as_str().unwrap().ends_with("/local.css"));
    view.read_with(cx, |v, _| {
        let bars = v.shell.feedback.all_editor_bars();
        assert_eq!(bars.len(), 1);
        assert!(bars[0].actions.is_empty());
    });
}

/// 主题切换只推变量；命令面板只遮盖与预览相交的部分。
#[gpui::test]
fn theme_and_overlay_keep_preview_instance(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "README.md", explorer(), cx);
    // 主题切换：推 theme 消息，不重建。
    fx.change(r#"{ "workbench.colorTheme": "Light 2026" }"#, cx);
    // 主题在真实后台线程加载，推进 GPUI 队列不保证加载已结束。
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        settle(cx);
        let ready = view.read_with(cx, |v, _| {
            v.markdown
                .fake
                .borrow()
                .posted
                .iter()
                .rev()
                .find(|m| m["type"] == "theme")
                .is_some_and(|m| m["kind"] == "vscode-light")
        });
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "浅色主题未推送到预览实例");
        std::thread::sleep(Duration::from_millis(5));
    }
    view.read_with(cx, |v, _| {
        let log = v.markdown.fake.borrow();
        assert_eq!(log.created, 1);
        let last_theme = log
            .posted
            .iter()
            .rev()
            .find(|m| m["type"] == "theme")
            .unwrap();
        assert_eq!(last_theme["kind"], "vscode-light");
    });
    // 命令面板打开：只裁切相交部分；关闭后恢复。
    cx.update(|window, cx| {
        let focus = view.read(cx).markdown.focus.clone().unwrap();
        window.focus(&focus);
    });
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_preview_clipped(v);
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.markdown_snapshot().visible);
        let log = v.markdown.fake.borrow();
        assert!(log.layout.flatten().is_some());
        assert!(log.occlusions.is_empty());
    });
}

fn assert_preview_clipped(view: &Workbench) {
    let log = view.markdown.fake.borrow();
    let preview = log.layout.flatten().unwrap();
    assert!(!log.occlusions.is_empty());
    for cut in &log.occlusions {
        assert_eq!(cut.intersect(&preview), *cut);
        assert_ne!(*cut, preview, "浮层不能遮盖整个预览");
    }
}

#[gpui::test]
fn markdown_preview_is_clipped_only_under_workbench_overlays(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "Long.md", explorer(), cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).markdown.focus.clone().unwrap();
        window.focus(&focus);
    });
    settle(cx);
    let (before, suspended) = view.read_with(cx, |v, _| {
        (v.markdown_snapshot(), v.markdown.fake.borrow().suspended)
    });

    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    view.read_with(cx, |v, _| assert_preview_clipped(v));
    cx.simulate_keystrokes("escape ctrl-b");
    settle(cx);

    // 收起侧栏后，设置菜单实际跨入预览。
    let gear = cx.debug_bounds("activity-manage").unwrap();
    cx.simulate_click(gear.center(), Modifiers::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-dropdown").is_some());
    view.read_with(cx, |v, _| assert_preview_clipped(v));

    // 模拟原生正文收到按下时的页面消息，旧渲染代次不得关闭菜单。
    let (sender, document, seq) = view.read_with(cx, |v, _| {
        (
            v.markdown.sender_for_test(),
            v.markdown.requested.unwrap().document.0,
            v.markdown_snapshot().render_sequence,
        )
    });
    let pointer_down = |seq| {
        sender
            .try_send(crate::markdown::backend::BackendEvent::Message(
                serde_json::json!({
                    "version": 1, "type": "pointerDown", "documentId": document, "seq": seq,
                }),
            ))
            .unwrap();
    };
    pointer_down(seq - 1);
    settle(cx);
    view.read_with(cx, |v, _| assert!(v.shell.menu_open()));
    pointer_down(seq);
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(!v.shell.menu_open());
        assert!(v.markdown.fake.borrow().occlusions.is_empty());
    });

    // 悬停在按钮底部，让提示实际跨入编辑器正文。
    let group = view.read_with(cx, |v, _| v.editor.focused.0);
    let selector = Box::leak(format!("editor-title-max-{group}").into_boxed_str());
    let max = cx.debug_bounds(selector).unwrap();
    cx.simulate_mouse_move(
        point(max.center().x, max.bottom() - px(2.0)),
        None,
        Modifiers::default(),
    );
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    view.read_with(cx, |v, _| assert_preview_clipped(v));
    cx.simulate_mouse_move(gear.center(), None, Modifiers::default());
    settle(cx);

    view.read_with(cx, |v, _| {
        let after = v.markdown_snapshot();
        assert_eq!(after.owner, before.owner);
        assert_eq!(after.render_sequence, before.render_sequence);
        let log = v.markdown.fake.borrow();
        assert_eq!(log.created, 1);
        assert_eq!(log.suspended, suspended);
        assert!(log.occlusions.is_empty());
    });
}

#[gpui::test]
fn markdown_native_child_pointer_exits_the_cached_toolbar_tooltip(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    struct Fixture {
        track_native: bool,
        has_tooltip: Rc<Cell<bool>>,
    }

    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let track_native = self.track_native;
            let has_tooltip = self.has_tooltip.clone();
            let color = gpui::rgb(0x101010).into();
            div()
                .size_full()
                .child(
                    div()
                        .id("native-tooltip-trigger")
                        .absolute()
                        .top(px(40.0))
                        .left(px(40.0))
                        .w(px(100.0))
                        .h(px(20.0))
                        .tooltip(crate::metadata::tooltip::tab_tooltip(
                            "Tooltip".to_owned(),
                            color,
                            color,
                            color,
                        )),
                )
                .child(
                    gpui::canvas(
                        move |bounds, window, _| {
                            if track_native {
                                // 平台测试窗始终报告原点，模拟鼠标离开 GPUI 后位于原生子区。
                                window.sync_pointer_over_native_child(bounds);
                            }
                        },
                        move |_, (), window, _| {
                            has_tooltip.set(window.native_child_occlusions().next().is_some());
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
        }
    }

    let has_tooltip = Rc::new(Cell::new(false));
    let (view, cx) = cx.add_window_view(|_, _| Fixture {
        track_native: false,
        has_tooltip: has_tooltip.clone(),
    });
    settle(cx);
    cx.simulate_mouse_move(point(px(60.0), px(50.0)), None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    assert!(has_tooltip.get());

    view.update(cx, |view, cx| {
        view.track_native = true;
        cx.notify();
    });
    settle(cx);
    assert!(!has_tooltip.get(), "原生子窗口接过鼠标后不再裁切旧提示");
}

/// 所有预览关闭后经过 `rove.markdown.webviewIdleTimeout` 销毁实例；超时前重新打开则复用。
#[gpui::test]
fn idle_timeout_disposes_the_instance(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{ "rove.markdown.webviewIdleTimeout": 5 }"#);
    let (view, cx) = fx.open(cx);
    open(&view, "README.md", explorer(), cx);
    view.update(cx, |v, cx| {
        v.editor.close_tabs(None, false);
        cx.notify();
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.markdown_snapshot().idle_pending);
        assert!(v.markdown.fake.borrow().suspended >= 1);
        assert_eq!(v.markdown.fake.borrow().disposed, 0);
    });
    cx.executor().advance_clock(Duration::from_secs(3));
    // 超时前重新打开：复用，不重建。
    open(&view, "Other.md", explorer(), cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.markdown.fake.borrow().created, 1);
        assert!(!v.markdown_snapshot().idle_pending);
    });
    view.update(cx, |v, cx| {
        v.editor.close_tabs(None, false);
        cx.notify();
    });
    settle(cx);
    cx.executor().advance_clock(Duration::from_secs(6));
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.markdown.fake.borrow().disposed, 1);
        assert_eq!(v.markdown_snapshot().lifecycle, Some("absent"));
    });
    // 回收后再打开：重新创建。
    open(&view, "README.md", explorer(), cx);
    view.read_with(cx, |v, _| assert_eq!(v.markdown.fake.borrow().created, 2));
}

#[gpui::test]
fn double_click_keeps_preview_when_unset_or_disabled(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "README.md", explorer(), cx);

    for settings in [
        "{}",
        r#"{"markdown.preview.doubleClickToSwitchToEditor":false}"#,
    ] {
        fx.change(settings, cx);
        assert_eq!(active_kind(&view, cx), ("README.md".into(), true));
        view.update(cx, |v, _| {
            let document = v.markdown.requested.unwrap().document;
            v.markdown
                .sender_for_test()
                .try_send(crate::markdown::backend::BackendEvent::Message(
                    serde_json::json!({
                        "version": 1, "type": "dblclick", "documentId": document.0, "line": 2.0,
                    }),
                ))
                .unwrap();
        });
        settle(cx);
        assert_eq!(
            active_kind(&view, cx),
            ("README.md".into(), true),
            "{settings}"
        );
    }
}

/// 显式开启后双击预览定位到源码行；并排时双向滚动同步（≥ 2000 行的文档）。
#[gpui::test]
fn double_click_and_scroll_sync(cx: &mut TestAppContext) {
    let fx = Fixture::new(r#"{"markdown.preview.doubleClickToSwitchToEditor":true}"#);
    let (view, cx) = fx.open(cx);
    open(
        &view,
        "Long.md",
        OpenOptions {
            presentation: crate::documents::Presentation::Source,
            ..explorer()
        },
        cx,
    );
    focus_editor(&view, cx);
    cx.simulate_keystrokes("ctrl-k v");
    settle(cx);
    let document = view.read_with(cx, |v, _| v.markdown.requested.unwrap().document);
    // 预览滚到第 3000 行 → 源码视图跟随。
    view.update(cx, |v, cx| {
        let sender = v.markdown.sender_for_test();
        let _ = sender.try_send(crate::markdown::backend::BackendEvent::Message(
            serde_json::json!({
                "version": 1, "type": "scroll", "documentId": document.0, "line": 3000.0,
            }),
        ));
        cx.notify();
    });
    settle(cx);
    let source_group = view.read_with(cx, |v, _| {
        *v.editor
            .groups
            .iter()
            .find(|(_, g)| g.current().is_some_and(|t| !is_markdown_preview(&t.kind)))
            .unwrap()
            .0
    });
    let code = view.read_with(cx, |v, _| {
        v.group_code(source_group, false).unwrap().clone()
    });
    code.read_with(cx, |c, _| {
        assert!(
            (c.scroll_position().top - 3000.0).abs() < 1.0,
            "{:?}",
            c.scroll_position()
        );
    });
    // 源码滚动 → 预览收到 scrollTo（预览自己引起的那次视口变化不回推）。
    let before = view.read_with(cx, |v, _| {
        v.markdown
            .fake
            .borrow()
            .posted
            .iter()
            .filter(|m| m["type"] == "scrollTo")
            .count()
    });
    code.update(cx, |c, cx| {
        c.set_scroll_position(
            crate::code_view::ScrollPosition {
                top: 4200.0,
                x: 0.0,
            },
            false,
            cx,
        )
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        let log = v.markdown.fake.borrow();
        let scrolls: Vec<_> = log
            .posted
            .iter()
            .filter(|m| m["type"] == "scrollTo")
            .collect();
        assert!(scrolls.len() > before);
        assert!((scrolls.last().unwrap()["line"].as_f64().unwrap() - 4200.0).abs() < 1.0);
    });
    // 双击预览第 1234 行 → 预览标签就地换成源码并定位。
    let preview_group = view.read_with(cx, |v, _| v.markdown.owner.unwrap().0);
    view.update(cx, |v, cx| {
        v.editor.focus(preview_group);
        let sender = v.markdown.sender_for_test();
        let _ = sender.try_send(crate::markdown::backend::BackendEvent::Message(
            serde_json::json!({
                "version": 1, "type": "dblclick", "documentId": document.0, "line": 1234.0,
            }),
        ));
        cx.notify();
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        let tab = v.editor.groups[&preview_group].current().unwrap();
        assert!(!is_markdown_preview(&tab.kind));
        assert_eq!(tab.view.cursor.line, Line(1234));
    });
}

/// #30：预览的缩放跟随宿主——`RasterizationScale` 用窗口的缩放系数（物理像素 bounds 由宿主给出），
/// 网页缩放只来自 `window.zoomLevel`，两者不叠加成两套缩放。跨显示器拖动后两者都跟着更新。
#[gpui::test]
fn preview_scale_follows_the_window_and_zoom_is_not_doubled(cx: &mut TestAppContext) {
    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "README.md", explorer(), cx);
    settle(cx);

    /// 逻辑 bounds、宿主缩放、物理矩形与网页缩放。
    fn probe(
        view: &Entity<Workbench>,
        cx: &mut VisualTestContext,
    ) -> (Bounds<gpui::Pixels>, f32, (f32, f32, f32, f32), f64) {
        view.read_with(cx, |v, _| {
            let log = v.markdown.fake.borrow();
            (
                log.layout.flatten().expect("预览可见"),
                log.scale,
                log.device_rect.expect("物理矩形"),
                log.zoom,
            )
        })
    }

    let (bounds_base, scale_base, _, zoom_base) = probe(&view, cx);
    assert_eq!(scale_base, cx.update(|window, _| window.scale_factor()));
    assert!((zoom_base - 1.0).abs() < 1e-9, "zoomLevel 0 → 缩放因子 1.0");

    for scale in [1.0f32, 1.25, 1.5, 2.0] {
        cx.simulate_scale_factor_change(scale);
        settle(cx);
        let (bounds, got_scale, rect, zoom) = probe(&view, cx);
        assert_eq!(got_scale, scale, "{scale}×：宿主缩放没有传给预览");
        // 逻辑 bounds 与缩放基本无关（窗口逻辑尺寸没变）：GPUI 把布局结果对齐到物理像素网格，
        // 所以允许不到 1 个逻辑像素的差，但不允许按缩放成比例变化。
        for (a, b, what) in [
            (bounds.origin.x, bounds_base.origin.x, "x"),
            (bounds.origin.y, bounds_base.origin.y, "y"),
            (bounds.size.width, bounds_base.size.width, "宽"),
            (bounds.size.height, bounds_base.size.height, "高"),
        ] {
            let d = (f32::from(a) - f32::from(b)).abs();
            assert!(d < 1.0, "{scale}×：逻辑 bounds 的{what}差了 {d} 像素");
        }
        // 物理矩形恰好是逻辑 bounds × 缩放，没有第二套缩放叠上去。
        let expect = (
            (f32::from(bounds.origin.x) * scale).round(),
            (f32::from(bounds.origin.y) * scale).round(),
            (f32::from(bounds.origin.x + bounds.size.width) * scale).round(),
            (f32::from(bounds.origin.y + bounds.size.height) * scale).round(),
        );
        assert_eq!(rect, expect, "{scale}×：物理矩形换算不对");
        assert!(
            (zoom - 1.0).abs() < 1e-9,
            "{scale}×：网页缩放被系统缩放污染了"
        );
    }

    // 窗口缩放（`window.zoomLevel`）只改网页缩放（1.2^level），不改 RasterizationScale。
    focus_editor(&view, cx);
    for _ in 0..2 {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                crate::shell::view::run_command(v, "workbench.action.zoomIn", window, cx)
            })
        });
        settle(cx);
    }
    let level = view.read_with(cx, |v, _| v.shell.zoom_level());
    assert_eq!(level, 2.0, "放大两次应当到 zoomLevel 2");
    let (_, scale, _, zoom) = probe(&view, cx);
    assert_eq!(scale, 2.0, "系统缩放仍然是当前显示器的");
    assert!(
        (zoom - 1.2f64.powi(2)).abs() < 1e-6,
        "网页缩放应当是 1.2^2，实际 {zoom}"
    );
}

#[gpui::test]
fn context_basket_collects_source_lines_from_the_markdown_preview(cx: &mut TestAppContext) {
    let fixture = Fixture::new("{}");
    let (view, cx) = fixture.open(cx);
    view.update(cx, |view, _| view.basket.use_test_state());
    open(&view, "Long.md", explorer(), cx);
    assert_eq!(active_kind(&view, cx), ("Long.md".to_string(), true));
    view.update(cx, |view, _| {
        let snapshot = view.markdown_snapshot();
        let document = view.markdown.requested.unwrap().document;
        assert!(snapshot.rendered && snapshot.visible);
        view.markdown
            .sender_for_test()
            .try_send(crate::markdown::backend::BackendEvent::Message(
                serde_json::json!({
                    "version": 1, "type": "sourceSelection",
                    "documentId": document.0, "seq": snapshot.render_sequence,
                    "first": 4, "last": 6, "x": 0.45, "y": 0.35,
                }),
            ))
            .unwrap();
    });
    settle(cx);
    view.read_with(cx, |view, _| {
        assert!(view.markdown_snapshot().visible);
        assert_preview_clipped(view);
    });
    super::basket_tests::click_basket_menu(cx, 0);
    settle(cx);
    assert_eq!(active_kind(&view, cx), ("Long.md".to_string(), true));
    view.read_with(cx, |view, _| {
        assert!(view.markdown_snapshot().visible);
        assert!(view.markdown.fake.borrow().occlusions.is_empty());
        let entries = view.basket.contents.items();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path.as_str(), "Long.md");
        assert_eq!((entries[0].lines.first(), entries[0].lines.last()), (5, 7));
    });
}

#[gpui::test]
fn preview_source_selection_is_scoped_to_the_visible_document_and_render(cx: &mut TestAppContext) {
    let fixture = Fixture::new("{}");
    let (view, cx) = fixture.open(cx);
    open(&view, "Long.md", explorer(), cx);
    #[derive(Default)]
    struct MenuCalls(usize);
    impl gpui::Global for MenuCalls {}

    view.update(cx, |view, cx| {
        cx.set_global(MenuCalls::default());
        view.register_markdown_context_menu(
            |_, _, _, cx| cx.global_mut::<MenuCalls>().0 += 1,
            |workbench| workbench.markdown_snapshot().visible,
        );
    });
    let (document, sequence) = view.read_with(cx, |view, _| {
        let snapshot = view.markdown_snapshot();
        assert!(snapshot.rendered && snapshot.visible);
        (
            view.markdown.requested.unwrap().document,
            snapshot.render_sequence,
        )
    });
    let send = |cx: &mut VisualTestContext,
                document: DocumentId,
                seq: u64,
                first: u64,
                last: u64,
                point: (f64, f64)| {
        view.update(cx, |view, _| {
            view.markdown
                .sender_for_test()
                .try_send(crate::markdown::backend::BackendEvent::Message(
                    serde_json::json!({
                        "version": 1, "type": "sourceSelection",
                        "documentId": document.0, "seq": seq, "first": first, "last": last,
                        "x": point.0, "y": point.1,
                    }),
                ))
                .unwrap();
        });
        settle(cx);
    };
    let selected = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.markdown_snapshot().source_selection.map(|selection| {
                (
                    selection.lines.start().0,
                    selection.lines.end().0,
                    selection.anchor,
                )
            })
        })
    };
    let center = (0.5, 0.5);
    let calls = |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<MenuCalls>().0);
    send(cx, document, sequence + 1, 5, 7, center);
    assert_eq!(selected(cx), None);
    send(cx, DocumentId(document.0 + 1), sequence, 5, 7, center);
    assert_eq!(selected(cx), None);
    send(cx, document, sequence, 5, 7, (0.0, 0.0));
    let (first, end, top_left) = selected(cx).unwrap();
    assert_eq!((first, end), (5, 8));
    send(cx, document, sequence, 5, 7, center);
    let (_, _, middle) = selected(cx).unwrap();
    assert!(middle.x > top_left.x && middle.y > top_left.y);
    assert_eq!(calls(cx), 2);
    send(cx, document, sequence, 5, 7, (1.01, 0.5));
    assert_eq!(selected(cx), None);
    send(cx, document, sequence, 3, u64::MAX, center);
    assert_eq!(selected(cx), None);
    send(cx, document, sequence, 5, 7, center);
    open(&view, "Other.md", explorer(), cx);
    assert_eq!(selected(cx), None);
}

/// #305: Both groups keep their own controller, even for the same document.
#[gpui::test]
fn split_markdown_previews_scroll_and_close_independently(cx: &mut TestAppContext) {
    use crate::documents::OpenTarget;
    use crate::markdown::backend::BackendEvent;

    let fx = Fixture::new("{}");
    let (view, cx) = fx.open(cx);
    open(&view, "Long.md", explorer(), cx);
    let left = view.read_with(cx, |v, _| v.editor.focused);

    open(
        &view,
        "Long.md",
        OpenOptions {
            target: OpenTarget::Beside,
            ..explorer()
        },
        cx,
    );
    let right = view.read_with(cx, |v, _| {
        *v.editor
            .groups
            .keys()
            .find(|&&group| group != left)
            .unwrap()
    });
    let (left_log, right_log) = view.read_with(cx, |v, _| {
        let left_state = v.markdown_snapshot_for_group(left).unwrap();
        let right_state = v.markdown_snapshot_for_group(right).unwrap();
        assert!(left_state.rendered && left_state.visible);
        assert!(right_state.rendered && right_state.visible);
        let left_log = v.markdown_for_group(left).fake.clone();
        let right_log = v.markdown_for_group(right).fake.clone();
        assert_eq!(left_log.borrow().created, 1);
        assert_eq!(right_log.borrow().created, 1);
        let left_bounds = left_log.borrow().layout.flatten().unwrap();
        let right_bounds = right_log.borrow().layout.flatten().unwrap();
        assert!(left_bounds.right() <= right_bounds.left());
        (left_log, right_log)
    });

    for (group, log, line) in [(left, &left_log, 12.0), (right, &right_log, 256.0)] {
        let doc = log
            .borrow()
            .posted
            .iter()
            .rev()
            .find(|m| m["type"] == "render")
            .unwrap()["documentId"]
            .clone();
        view.read_with(cx, |v, _| {
            v.markdown_for_group(group)
                .sender_for_test()
                .try_send(BackendEvent::Message(serde_json::json!({
                    "version": 1, "type": "scroll", "documentId": doc, "line": line,
                })))
                .unwrap();
        });
    }
    settle(cx);
    view.update(cx, |v, ctx| {
        v.editor.focus(left);
        ctx.notify();
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.markdown_snapshot_for_group(left).unwrap().scroll_line,
            Some(12.0)
        );
        assert_eq!(
            v.markdown_snapshot_for_group(right).unwrap().scroll_line,
            Some(256.0)
        );
    });

    let maximize = Box::leak(format!("editor-title-max-{}", right.0).into_boxed_str());
    let button = cx.debug_bounds(maximize).unwrap();
    cx.simulate_mouse_move(
        point(button.center().x, button.bottom() - px(2.0)),
        None,
        Modifiers::default(),
    );
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    assert!(left_log.borrow().occlusions.is_empty());
    assert!(!right_log.borrow().occlusions.is_empty());

    open(
        &view,
        "Other.md",
        OpenOptions {
            target: OpenTarget::Group(right),
            ..explorer()
        },
        cx,
    );
    let rendered_other = right_log
        .borrow()
        .posted
        .iter()
        .rev()
        .find(|m| m["type"] == "render")
        .unwrap()["html"]
        .as_str()
        .unwrap()
        .contains("Other");
    assert!(rendered_other);
    assert_eq!(right_log.borrow().created, 1);

    view.update(cx, |v, ctx| {
        v.editor.close_group(right);
        ctx.notify();
    });
    settle(cx);
    assert_eq!(right_log.borrow().disposed, 1);
    assert_eq!(left_log.borrow().disposed, 0);
    view.read_with(cx, |v, _| {
        let retained = v.markdown_snapshot_for_group(left).unwrap();
        assert!(retained.rendered && retained.visible);
        assert_eq!(retained.scroll_line, Some(12.0));
        assert!(v.markdown_snapshot_for_group(right).is_none());
    });
}
