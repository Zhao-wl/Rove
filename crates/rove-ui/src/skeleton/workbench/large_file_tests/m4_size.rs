//! M4 场景 24：核对大小分级、可用的编辑功能与只读行为。

use super::*;
use rove_base::Position;

const M4_SIZE_PREFIX: &str = "class FoldingProbe {
    int Method() {
        int needle = 1;
        return needle + ((needle));
    }
}
";
const M4_HUGE_THRESHOLD: usize = 512 * 1024;

fn m4_size_settings(optimize: bool, huge_threshold: Option<usize>) -> serde_json::Value {
    let mut settings = serde_json::json!({
        "editor.minimap.enabled": true,
        "editor.stickyScroll.enabled": true,
        "editor.bracketPairColorization.enabled": true,
        "editor.occurrencesHighlight": "singleFile",
        "editor.semanticHighlighting.enabled": true,
        "editor.folding": true,
        "editor.foldingStrategy": "auto",
        "editor.wordWrap": "on",
        "rove.index.enabled": false,
    });
    if !optimize {
        settings["editor.largeFileOptimizations"] = false.into();
    }
    if let Some(bytes) = huge_threshold {
        settings["rove.largeFile.threshold"] = bytes.into();
    }
    settings
}

fn m4_size_fixture(optimize: bool) -> Fixture {
    let settings = m4_size_settings(optimize, Some(M4_HUGE_THRESHOLD));
    let f = Fixture::new(&settings.to_string());
    // 让 Large 命中 30 万行的真实打开阈值。空行将文件控制在 300 KiB 内，
    // 首屏的语法、缩进、括号和同名单词仍有可观测的结果。
    let mut large = M4_SIZE_PREFIX.to_owned();
    large.push_str(&"\n".repeat(300_000));
    assert!(large.len() < M4_HUGE_THRESHOLD);
    std::fs::write(f.folder.path().join("m4-large.cs"), large).unwrap();

    // 同样的首屏和语言。独立的短阈值使这个文件走实际内存映射路径。
    let padding = format!("// {}\n", "x".repeat(128));
    let mut huge = M4_SIZE_PREFIX.to_owned();
    huge.push_str(&padding.repeat(M4_HUGE_THRESHOLD.div_ceil(padding.len())));
    std::fs::write(f.folder.path().join("m4-huge.cs"), huge).unwrap();
    f
}

fn m4_has_keyword_color(code: &CodeView) -> bool {
    code.merged_decorations(0).is_some_and(|line| {
        line.runs
            .iter()
            .any(|run| run.range.contains(&0) && run.style.foreground.is_some())
    })
}

struct M4SizeTrace<'a> {
    project: &'a str,
    optimize: bool,
    axis: &'a str,
    start: Instant,
}

impl M4SizeTrace<'_> {
    fn stage(&self, phase: &str) {
        eprintln!(
            "M4_SIZE_STAGE project={} optimize={} axis={} phase={} elapsed_ms={}",
            self.project,
            self.optimize,
            self.axis,
            phase,
            self.start.elapsed().as_millis()
        );
    }
}

fn m4_size_stage(trace: Option<&M4SizeTrace<'_>>, phase: &str) {
    if let Some(trace) = trace {
        trace.stage(phase);
    }
}

fn m4_check_large(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    resource: Resource,
    optimize: bool,
    trace: Option<&M4SizeTrace<'_>>,
) {
    use crate::code_view::folding::FoldSource;
    use rove_buffer::SizeClass;

    m4_open_size_document(view, cx, resource, trace);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    let expected_size = if optimize {
        SizeClass::Large
    } else {
        SizeClass::Normal
    };
    assert_eq!(document(view, cx).metadata.size, expected_size);
    assert_eq!(code.read_with(cx, |c, _| c.document_level()), expected_size);

    // 以光标命中两个以上同名单词，不借助选中文字高亮。
    m4_size_stage(trace, "feature-caret-start");
    code.update(cx, |c, cx| {
        let at = Position {
            line: Line(3),
            column: rove_base::Utf8Column(16),
        };
        c.set_selection(crate::code_view::Selection::caret(at), None, cx);
    });
    m4_size_stage(trace, "feature-wait-start");
    wait_tail(cx, |cx| {
        code.read_with(cx, |c, _| {
            m4_has_keyword_color(c)
                && (optimize || c.occurrence_text().as_deref() == Some("needle"))
                && c.fold_ranges().iter().any(|r| {
                    r.source
                        == if optimize {
                            FoldSource::Indentation
                        } else {
                            FoldSource::Syntax
                        }
                })
        })
    });
    code.read_with(cx, |c, _| {
        assert_eq!(c.minimap_width(800.0) > 0.0, !optimize, "缩略图占位宽度");
        assert_eq!(c.sticky_enabled(), !optimize, "粘性滚动");
        assert_eq!(!c.bracket_colors(3).is_empty(), !optimize, "实际括号着色");
        assert_eq!(
            c.occurrence_text().as_deref(),
            (!optimize).then_some("needle"),
            "同名单词"
        );
        assert_eq!(c.semantic_enabled(), !optimize, "语义着色层");
        assert!(c.folding_enabled(), "Large 仍支持缩进折叠");
        if optimize {
            assert!(!c
                .fold_ranges()
                .iter()
                .any(|r| r.source == FoldSource::Syntax));
        }
        assert!(c.word_wrap_enabled(), "Large 保留软换行");
        assert!(!c.is_read_only(), "Large 保持可编辑");
    });

    m4_size_stage(trace, "features-ready");
    m4_size_stage(trace, "fold-start");
    let fold = crate::code_view::commands::action_for("editor.fold").unwrap();
    cx.update(|window, cx| window.dispatch_action(fold, cx));
    settle(cx);
    assert!(
        !code.read_with(cx, |c, _| c.folds()).is_empty(),
        "真实折叠命令折叠了方法体"
    );
    m4_size_stage(trace, "fold-ready");
    cx.simulate_keystrokes("alt-z");
    settle(cx);
    assert!(
        !code.read_with(cx, |c, _| c.word_wrap_enabled()),
        "Large 可通过 Alt+Z 切换软换行"
    );
    m4_size_stage(trace, "wrap-toggle-ready");
    cx.simulate_keystrokes("ctrl-h");
    settle(cx);
    let find = view.read_with(cx, |v, _| v.find_host().clone());
    find.read_with(cx, |find, cx| {
        assert!(find.replace_allowed());
        assert!(find.replace_shown(cx), "Large 的 Ctrl+H 展开替换");
    });
    m4_size_stage(trace, "replace-ready");
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    refresh(cx);
    let before = code.read_with(cx, |c, _| c.version());
    m4_size_stage(trace, "edit-start");
    if trace.is_some() {
        // Use the same single-key dispatch as simulate_input, without draining tasks
        // for whole-document syntax analysis after the editor commits the keystroke.
        let accepted = cx.update(|window, cx| {
            window.dispatch_keystroke(gpui::Keystroke::parse("x").unwrap(), cx)
        });
        m4_size_stage(trace, "edit-dispatch-returned");
        assert!(accepted, "已聚焦的代码视图应处理字符输入");
    } else {
        cx.simulate_input("x");
        settle(cx);
    }
    let after = code.read_with(cx, |c, _| c.version());
    assert_ne!(after, before, "Large 的编辑输入应改变文本");
    if trace.is_some() {
        let id = document(view, cx).id;
        let session_version = view.read_with(cx, |v, _| {
            v.editing
                .saves
                .borrow()
                .file(id)
                .map(|file| file.session().buffer().version())
        });
        assert_eq!(session_version, Some(after), "可编辑缓冲应同时提交同一事务");
        m4_size_stage(trace, "edit-transaction-observed");
    }
    m4_size_stage(trace, "interactions-ready");
}

fn m4_check_huge(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    resource: Resource,
    trace: Option<&M4SizeTrace<'_>>,
) {
    use rove_buffer::SizeClass;

    m4_open_size_document(view, cx, resource, trace);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    assert_eq!(document(view, cx).metadata.size, SizeClass::Huge);
    code.read_with(cx, |c, _| {
        assert_eq!(c.document_level(), SizeClass::Huge);
        assert_eq!(c.minimap_width(800.0), 0.0);
        assert!(!c.sticky_enabled());
        assert!(c.bracket_colors(3).is_empty());
        assert!(c.occurrence_text().is_none());
        assert!(!c.semantic_enabled());
        assert!(c.syntax_snapshot().is_none());
        assert!(!m4_has_keyword_color(c), "Huge 的首屏关键字无语法颜色");
        assert!(!c.folding_enabled());
        assert!(c.fold_ranges().is_empty());
        assert!(!c.word_wrap_enabled());
        assert!(c.read_only().contains(&ReadOnlyReason::HugeFile));
    });

    m4_size_stage(trace, "features-ready");
    m4_size_stage(trace, "read-only-actions-start");
    let before = code.read_with(cx, |c, _| c.version());
    for id in [
        "editor.fold",
        "workbench.action.files.toggleActiveEditorReadonlyInSession",
    ] {
        let action = crate::code_view::commands::action_for(id).unwrap();
        cx.update(|window, cx| window.dispatch_action(action, cx));
        settle(cx);
    }
    cx.simulate_keystrokes("alt-z");
    settle(cx);
    cx.simulate_input("x");
    settle(cx);
    code.read_with(cx, |c, _| {
        assert!(c.folds().is_empty(), "Huge 的折叠命令应无效");
        assert!(!c.word_wrap_enabled());
        assert!(
            c.read_only().contains(&ReadOnlyReason::HugeFile),
            "命令不能解除超大文件只读"
        );
        assert_eq!(c.version(), before, "编辑输入不能改变文本");
    });

    m4_size_stage(trace, "read-only-actions-ready");
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    cx.simulate_keystrokes("ctrl-h");
    settle(cx);
    let find = view.read_with(cx, |v, _| v.find_host().clone());
    find.read_with(cx, |find, cx| {
        assert!(find.is_visible(), "Huge 保留文内查找");
        assert!(!find.replace_allowed());
        assert!(!find.replace_shown(cx), "Huge 的 Ctrl+H 不展开替换");
    });
    code.read_with(cx, |c, _| {
        assert!(c.syntax_snapshot().is_none());
        assert!(!m4_has_keyword_color(c), "Huge 不应应用延后返回的语法颜色");
    });
    m4_size_stage(trace, "interactions-ready");
}

#[gpui::test]
fn m4_size_optimizations_gate_large_and_huge_workbench_features(cx: &mut TestAppContext) {
    let f = m4_size_fixture(true);
    let (view, cx) = f.open(cx);
    m4_check_large(
        &view,
        cx,
        Resource::Workspace(WorkspacePath::new("m4-large.cs").unwrap()),
        true,
        None,
    );
    m4_check_huge(
        &view,
        cx,
        Resource::Workspace(WorkspacePath::new("m4-huge.cs").unwrap()),
        None,
    );
}

#[gpui::test]
fn m4_size_optimizations_false_keeps_only_the_huge_restrictions(cx: &mut TestAppContext) {
    let f = m4_size_fixture(false);
    let (view, cx) = f.open(cx);
    m4_check_large(
        &view,
        cx,
        Resource::Workspace(WorkspacePath::new("m4-large.cs").unwrap()),
        false,
        None,
    );
    m4_check_huge(
        &view,
        cx,
        Resource::Workspace(WorkspacePath::new("m4-huge.cs").unwrap()),
        None,
    );
}

fn m4_open_size_document(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    resource: Resource,
    trace: Option<&M4SizeTrace<'_>>,
) {
    m4_size_stage(trace, "open-request");
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                resource.clone(),
                OpenOptions::default(),
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    m4_size_stage(trace, "open-dispatched");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut first_refresh = true;
    loop {
        refresh(cx);
        if std::mem::take(&mut first_refresh) {
            m4_size_stage(trace, "first-refresh-complete");
        }
        let (bound, current) = view.read_with(cx, |v, cx| {
            let doc = v.active_large_file_document();
            let editor = v.code_view().read(cx);
            let bound = doc.as_ref().is_some_and(|doc| {
                doc.resource == resource
                    && editor
                        .text()
                        .is_some_and(|text| Arc::ptr_eq(text, &doc.text))
            });
            let current = doc.map(|doc| (doc.resource.clone(), doc.metadata.size));
            (bound, current)
        });
        if bound {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "场景24无法绑定目标 {resource:?}，当前文档 {current:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    m4_size_stage(trace, "document-bound");
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    refresh(cx);
    m4_size_stage(trace, "reveal-ready");
}

// File sizes are isolated diagnostic inputs. The prefix is identical across
// axes so a change in source syntax does not masquerade as level gating.
fn m4_write_threshold_sample(path: &std::path::Path, bytes: u64) {
    use std::io::{BufWriter, Write};
    let mut out = BufWriter::new(std::fs::File::create(path).unwrap());
    out.write_all(M4_SIZE_PREFIX.as_bytes()).unwrap();
    let mut line = [b'x'; 1024];
    line[..3].copy_from_slice(b"// ");
    line[1023] = b'\n';
    let remaining = bytes - M4_SIZE_PREFIX.len() as u64;
    let full_lines = remaining / line.len() as u64;
    for _ in 0..full_lines {
        out.write_all(&line).unwrap();
    }
    out.write_all(&[b' '; 1024][..(remaining % line.len() as u64) as usize])
        .unwrap();
    out.flush().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), bytes);
    assert!(full_lines + 10 < rove_buffer::size::LARGE_FILE_LINES);
}

// Preserve the old source and filler throughout the first viewport. Past that,
// keep the same line width but use one block comment to avoid thousands of syntax nodes.
fn m4_write_byte_axis_block_comment(path: &std::path::Path, bytes: u64) {
    use std::io::{BufWriter, Write};

    const HEAD_LINES: u64 = 128;
    let mut out = BufWriter::new(std::fs::File::create(path).unwrap());
    out.write_all(M4_SIZE_PREFIX.as_bytes()).unwrap();
    let mut line = [b'x'; 1024];
    line[..3].copy_from_slice(b"// ");
    line[1023] = b'\n';
    for _ in 0..HEAD_LINES {
        out.write_all(&line).unwrap();
    }

    let open = b"/*\n";
    let close = b"*/\n";
    out.write_all(open).unwrap();
    let remaining = bytes
        - M4_SIZE_PREFIX.len() as u64
        - HEAD_LINES * line.len() as u64
        - (open.len() + close.len()) as u64;
    line[..3].fill(b'x');
    let full_lines = remaining / line.len() as u64;
    for _ in 0..full_lines {
        out.write_all(&line).unwrap();
    }
    out.write_all(&line[..(remaining % line.len() as u64) as usize])
        .unwrap();
    out.write_all(close).unwrap();
    out.flush().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), bytes);
    let prefix_lines = M4_SIZE_PREFIX.bytes().filter(|&b| b == b'\n').count() as u64;
    assert!(prefix_lines + HEAD_LINES + full_lines + 3 < rove_buffer::size::LARGE_FILE_LINES);
}

fn m4_close_size_document(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    trace: &M4SizeTrace<'_>,
) {
    use crate::save::registry as save_ids;

    let (group, tab, document, dirty) = view.read_with(cx, |view, _| {
        let tab = view.editor.active().current().unwrap();
        (
            view.editor.focused,
            tab.id,
            tab.opened().unwrap().document.id,
            tab.dirty,
        )
    });
    trace.stage("tab-close-start");
    view.update(cx, |view, cx| view.close_tab_checked(group, tab, cx));
    trace.stage("tab-close-request-returned");
    if dirty {
        let key = format!("{}{}", save_ids::KEY_CLOSE, document.0);
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.shell.feedback.modal().map(|modal| modal.key.as_ref()),
                Some(key.as_str()),
                "脏测试文件走生产关闭确认",
            );
        });
        trace.stage("tab-discard-start");
        view.update(cx, |view, cx| {
            // Route through the same feedback action as the rendered button so
            // the modal is dismissed before the close event reaches the workbench.
            view.shell
                .feedback
                .act(&key, save_ids::ACTION_DONT_SAVE)
                .unwrap();
            cx.notify();
        });
        trace.stage("tab-discard-returned");
        wait_tail(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.shell.feedback.modal().is_none()
                    && view.open_document(document).is_none()
                    && !view.editor.highlighting(document)
            })
        });
        trace.stage("tab-discard-modal-cleared");
    }
    view.read_with(cx, |view, _| {
        assert!(
            view.shell.feedback.modal().is_none(),
            "测试标签关闭后没有模态框保留焦点"
        );
        assert!(view.open_document(document).is_none(), "已关闭测试标签");
        assert!(
            !view.editor.highlighting(document),
            "最后一个标签关闭后移除语法任务"
        );
    });
    trace.stage("tab-closed-analysis-released");
}

fn m4_read_canonical_dir(variable: &str) -> PathBuf {
    let path = std::env::var_os(variable).unwrap_or_else(|| panic!("缺少 {variable}"));
    let path = std::fs::canonicalize(path).unwrap_or_else(|e| panic!("{variable} 无法解析：{e}"));
    assert!(path.is_dir(), "{variable} 必须指向目录");
    path
}

#[gpui::test]
#[ignore = "scenario 24 uses the two configured real Unity roots and an isolated scratch directory"]
fn m4_scenario_24_real_workspace_threshold_probe(cx: &mut TestAppContext) {
    use rove_buffer::size::{DEFAULT_HUGE_FILE_BYTES, LARGE_FILE_BYTES, LARGE_FILE_LINES};

    assert_eq!(LARGE_FILE_BYTES, 20 * 1024 * 1024);
    assert_eq!(LARGE_FILE_LINES, 300_000);
    assert_eq!(DEFAULT_HUGE_FILE_BYTES, 64 * 1024 * 1024);

    let medium = std::fs::canonicalize(rove_test_support::require_unity_project!(
        rove_test_support::UnityProject::Medium
    ))
    .unwrap();
    let large = std::fs::canonicalize(rove_test_support::require_unity_project!(
        rove_test_support::UnityProject::Large
    ))
    .unwrap();
    let scratch = m4_read_canonical_dir("ROVE_M4_SCENARIO24_SCRATCH");
    assert_ne!(medium, large, "场景 24 要求两个不同的 Unity 根");
    for root in [&medium, &large] {
        assert!(root.join("Assets").is_dir() && root.join("ProjectSettings").is_dir());
        assert!(
            !scratch.starts_with(root) && !root.starts_with(&scratch),
            "场景 24 暂存目录不得与 Unity 根互相包含"
        );
    }
    for variable in ["APPDATA", "LOCALAPPDATA", "TEMP", "TMP"] {
        let path = m4_read_canonical_dir(variable);
        assert!(
            path.starts_with(&scratch),
            "{variable} 必须位于隔离暂存目录"
        );
    }
    let project = std::env::var("ROVE_M4_SCENARIO24_PROJECT").unwrap();
    let root = match project.as_str() {
        "medium" => medium,
        "large" => large,
        _ => panic!("ROVE_M4_SCENARIO24_PROJECT 只接受 medium 或 large"),
    };
    let optimize = match std::env::var("ROVE_M4_SCENARIO24_OPTIMIZE")
        .unwrap()
        .as_str()
    {
        "true" => true,
        "false" => false,
        _ => panic!("ROVE_M4_SCENARIO24_OPTIMIZE 只接受 true 或 false"),
    };
    let selected_axis = match std::env::var("ROVE_M4_SCENARIO24_AXIS") {
        Ok(axis) if matches!(axis.as_str(), "bytes" | "lines" | "huge-default") => Some(axis),
        Err(std::env::VarError::NotPresent) => None,
        _ => panic!("ROVE_M4_SCENARIO24_AXIS 只接受 bytes、lines 或 huge-default"),
    };
    let user = tempfile::tempdir_in(&scratch).unwrap();
    let fixtures = tempfile::tempdir_in(&scratch).unwrap();
    let mut values = m4_size_settings(optimize, None);
    values["rove.update.mode"] = "none".into();
    std::fs::write(user.path().join("settings.json"), values.to_string()).unwrap();
    let mut options = SettingsOptions::new(user.path(), user.path().join("backup"));
    options.watch = None;
    let settings = Arc::new(SettingsService::open(
        options,
        crate::app_settings::registry().unwrap(),
    ));
    let policy = rove_buffer::SizePolicy::read(&*settings).unwrap();
    assert_eq!(policy.huge_bytes, DEFAULT_HUGE_FILE_BYTES);
    assert_eq!(policy.optimize, optimize);

    let trace = M4SizeTrace {
        project: &project,
        optimize,
        axis: "workspace",
        start: Instant::now(),
    };
    trace.stage("fixtures-start");
    let by_bytes = fixtures.path().join("m4-bytes-20m.cs");
    let huge = fixtures.path().join("m4-default-huge-64m.cs");
    m4_write_byte_axis_block_comment(&by_bytes, LARGE_FILE_BYTES);
    m4_write_threshold_sample(&huge, DEFAULT_HUGE_FILE_BYTES);
    let by_lines = fixtures.path().join("m4-lines-300k.cs");
    let prefix_breaks = M4_SIZE_PREFIX.bytes().filter(|&b| b == b'\n').count();
    let line_breaks = LARGE_FILE_LINES as usize - 1;
    let mut text = M4_SIZE_PREFIX.to_owned();
    text.push_str(&"\n".repeat(line_breaks - prefix_breaks));
    assert!(text.len() < LARGE_FILE_BYTES as usize);
    std::fs::write(&by_lines, text).unwrap();
    trace.stage("fixtures-ready");
    trace.stage("window-start");
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view =
            Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx)
                .unwrap();
        edit_host::attach_close_confirmation(&mut view, window, cx);
        view
    });
    trace.stage("window-created");
    cx.run_until_parked();
    trace.stage("window-ready");
    for (axis, path, expected) in [
        ("bytes", &by_bytes, LARGE_FILE_BYTES),
        ("lines", &by_lines, LARGE_FILE_LINES),
    ] {
        if selected_axis
            .as_deref()
            .is_some_and(|selected| selected != axis)
        {
            continue;
        }
        let resource = Resource::File(path.clone());
        let axis_trace = M4SizeTrace { axis, ..trace };
        m4_check_large(&view, cx, resource, optimize, Some(&axis_trace));
        println!("M4_SIZE_PROJECT {project} optimize={optimize} axis={axis} boundary={expected} result=ok");
        m4_close_size_document(&view, cx, &axis_trace);
    }
    if selected_axis
        .as_deref()
        .is_none_or(|selected| selected == "huge-default")
    {
        let axis_trace = M4SizeTrace {
            axis: "huge-default",
            ..trace
        };
        m4_check_huge(&view, cx, Resource::File(huge), Some(&axis_trace));
        println!(
            "M4_SIZE_PROJECT {project} optimize={optimize} axis=huge-default boundary={DEFAULT_HUGE_FILE_BYTES} result=ok"
        );
        m4_close_size_document(&view, cx, &axis_trace);
    }

    trace.stage("window-close-start");
    assert!(cx.simulate_close(), "生产关闭回调应接受关闭已清空的工作台");
    trace.stage("window-close-accepted");
    let handle = cx.update(|window, _| {
        let handle = window.window_handle();
        window.remove_window();
        handle
    });
    assert!(handle.update(&mut cx.cx, |_, _, _| ()).is_err());
    trace.stage("window-removed");

    trace.stage("workbench-drop-start");
    drop(view);
    trace.stage("workbench-drop-returned");
    trace.stage("fixture-dir-drop-start");
    drop(fixtures);
    trace.stage("fixture-dir-drop-returned");
    trace.stage("user-dir-drop-start");
    drop(user);
    trace.stage("user-dir-drop-returned");
    trace.stage("test-body-complete");
}
