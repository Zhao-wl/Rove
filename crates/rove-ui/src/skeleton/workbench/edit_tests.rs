//! #47：窗口级入口测试——真实 GPUI 窗口里“打开 → 编辑 → 保存 → 外部修改 → 重载”，以及新建未命名
//! 文档、关闭确认、已删除徽标、#38 `BufferStates` 的编辑 / 保存登记。
//!
//! 运行：`cargo test -p rove-ui edit_tests`
use super::*;
use crate::documents::OpenOptions;
use crate::save::registry as ids;
use gpui::{TestAppContext, VisualTestContext};
use rove_config::{SettingsOptions, SettingsService};

struct Fixture {
    _user: tempfile::TempDir,
    folder: tempfile::TempDir,
    service: Arc<SettingsService>,
}

impl Fixture {
    fn new() -> Self {
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("settings.json"), "{}").unwrap();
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

    fn file(&self, path: &str, text: &str) -> PathBuf {
        let full = self.folder.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, text).unwrap();
        full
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
        (view, cx)
    }
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..6 {
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
        cx.run_until_parked();
    }
}

fn open_file(view: &Entity<Workbench>, cx: &mut VisualTestContext, path: &str) -> Entity<CodeView> {
    view.update(cx, |v, _| {
        v.open_documents()
            .open(
                Resource::Workspace(WorkspacePath::new(path).unwrap()),
                OpenOptions::default(),
                Cancellation::default(),
            )
            .unwrap();
    });
    settle(cx);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    settle(cx);
    code
}

fn save_action(cx: &mut VisualTestContext, id: &str) {
    let action = ids::action_for(id).unwrap();
    cx.update(|window, cx| window.dispatch_action(action, cx));
    settle(cx);
}

fn shown_text(code: &Entity<CodeView>, cx: &mut VisualTestContext) -> String {
    code.read_with(cx, |c, _| {
        let t = c.text().unwrap();
        let mut out = String::new();
        t.visit_chunks(
            rove_base::Span::new(
                rove_base::ByteOffset(0),
                rove_base::ByteOffset(t.byte_len()),
            )
            .unwrap(),
            &mut |s| out.push_str(s),
        )
        .unwrap();
        out
    })
}

fn active_tab<R>(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&Workbench, &Tab) -> R,
) -> R {
    view.read_with(cx, |v, _| f(v, v.editor.active().current().unwrap()))
}

fn active_doc(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> DocumentId {
    active_tab(view, cx, |_, t| t.opened().unwrap().document.id)
}

/// 外部修改：文件监听的事件（直接交给窗口，避免依赖系统监听的时序），等过合并的安静期。
fn external_change(view: &Entity<Workbench>, cx: &mut VisualTestContext, event: FileEvent) {
    view.update(cx, |v, cx| v.note_disk_events(&[event], cx));
    // 合并器按真实时间判定安静期（最长等待 1 s；系统监听也可能补报同一路径），定时器走测试时钟：
    // 两者都推进过去。
    std::thread::sleep(Duration::from_millis(1100));
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(1100));
        settle(cx);
    }
}

#[gpui::test]
fn edit_save_external_change_reload_through_real_window(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let lines: String = (0..200).map(|i| format!("line {i}\n")).collect();
    let disk = fx.file("notes.txt", &lines);
    let (view, cx) = fx.open(cx);
    let code = open_file(&view, cx, "notes.txt");
    assert!(
        code.read_with(cx, |c, _| c.is_editable()),
        "普通文件建好 TextFile 后可编辑"
    );

    // 编辑：滚到中部，在第 150 行行首输入。
    code.update(cx, |c, cx| {
        c.set_scroll_position(ScrollPosition { top: 100.0, x: 0.0 }, false, cx);
        c.set_selection(
            Selection::caret(rove_base::Position {
                line: Line(150),
                column: rove_base::Utf8Column(0),
            }),
            None,
            cx,
        );
    });
    settle(cx);
    cx.simulate_input("X");
    settle(cx);
    assert!(shown_text(&code, cx).contains("Xline 150\n"));
    assert!(active_tab(&view, cx, |_, t| t.dirty), "编辑后标签显示脏点");
    let doc = active_doc(&view, cx);
    let version = code.read_with(cx, |c, _| c.version());
    assert_eq!(
        active_tab(&view, cx, |_, t| t
            .opened()
            .unwrap()
            .document
            .text
            .version()),
        version,
        "打开文档服务里的文档换成了编辑后的快照"
    );

    // 保存：ctrl+s → SaveController（后台写盘）。
    save_action(cx, ids::SAVE);
    let written = std::fs::read_to_string(&disk).unwrap();
    assert!(written.contains("Xline 150\n"));
    assert!(!active_tab(&view, cx, |_, t| t.dirty), "保存后脏点消失");

    // 撤销回保存点之前又变脏，重做回到保存点又干净。
    let undo = code_view::commands::action_for("undo").unwrap();
    cx.update(|window, cx| window.dispatch_action(undo, cx));
    settle(cx);
    assert!(active_tab(&view, cx, |_, t| t.dirty));
    let redo = code_view::commands::action_for("redo").unwrap();
    cx.update(|window, cx| window.dispatch_action(redo, cx));
    settle(cx);
    assert!(!active_tab(&view, cx, |_, t| t.dirty));

    // 外部修改（本地没有修改）：静默重载，新快照交给代码视图，滚动位置不变。
    let top_before = code.read_with(cx, |c, _| c.scroll_position().top);
    let changed = written.replace("line 10\n", "line ten\n");
    std::fs::write(&disk, &changed).unwrap();
    external_change(
        &view,
        cx,
        FileEvent::Changed(WorkspacePath::new("notes.txt").unwrap()),
    );
    assert_eq!(shown_text(&code, cx), changed, "重载后视图显示磁盘内容");
    let top_after = code.read_with(cx, |c, _| c.scroll_position().top);
    assert!((top_before - top_after).abs() < 1e-6, "重载保持滚动位置");
    assert!(!active_tab(&view, cx, |_, t| t.dirty));
    assert_eq!(active_doc(&view, cx), doc, "文档身份不变");
    assert_eq!(
        view.read_with(cx, |v, _| v.shell.feedback.editor_bars(doc).count()),
        0,
        "本地无修改时不弹提示条"
    );

    // 本地有修改时外部修改：提示条（不静默覆盖本地修改）。
    cx.simulate_input("Y");
    settle(cx);
    std::fs::write(&disk, changed.replace("line 20\n", "line twenty\n")).unwrap();
    external_change(
        &view,
        cx,
        FileEvent::Changed(WorkspacePath::new("notes.txt").unwrap()),
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.shell.feedback.editor_bars(doc).count()),
        1
    );
    assert!(shown_text(&code, cx).contains("line 20\n"), "本地修改保留");

    // 文件被删除：标签显示“已删除”，内容保留。
    std::fs::remove_file(&disk).unwrap();
    external_change(
        &view,
        cx,
        FileEvent::Removed(WorkspacePath::new("notes.txt").unwrap()),
    );
    assert!(active_tab(&view, cx, |v, t| v.tab_deleted(t)));
    assert!(
        shown_text(&code, cx).contains("XYline 150\n")
            || shown_text(&code, cx).contains("YXline 150\n")
    );
}

#[gpui::test]
fn csharp_edits_and_saves_reach_buffer_states(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    fx.file("Assets/A.cs", "class A\n{\n    void F() {}\n}\n");
    let (view, cx) = fx.open(cx);
    let code = open_file(&view, cx, "Assets/A.cs");
    let path = "Assets/A.cs";
    let registered = view.read_with(cx, |v, _| v.nav.router.buffers().get(path).is_some());
    assert!(registered, "打开的 C# 文档已登记到 BufferStates");
    code.update(cx, |c, cx| {
        c.set_selection(
            Selection::caret(rove_base::Position {
                line: Line(0),
                column: rove_base::Utf8Column(0),
            }),
            None,
            cx,
        )
    });
    cx.simulate_input("public ");
    settle(cx);
    let version = code.read_with(cx, |c, _| c.version());
    let state = view
        .read_with(cx, |v, _| v.nav.router.buffers().get(path))
        .unwrap();
    assert_eq!(state.version, version, "编辑事务经 edited 登记");
    assert_eq!(
        state.current_hash, None,
        "未保存的修改：磁盘内容与缓冲区不同"
    );
    save_action(cx, ids::SAVE);
    let state = view
        .read_with(cx, |v, _| v.nav.router.buffers().get(path))
        .unwrap();
    assert!(state.current_hash.is_some(), "保存后经 saved 登记磁盘哈希");
    assert_eq!(state.version, code.read_with(cx, |c, _| c.version()));
}

#[gpui::test]
fn edits_during_save_stay_dirty_until_the_new_snapshot_is_saved(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let path = "Assets/A.cs";
    let disk = fx.file(path, "class A\n{}\n");
    let (view, cx) = fx.open(cx);
    let code = open_file(&view, cx, path);
    let document = active_doc(&view, cx);
    let original_start = rove_base::Position {
        line: Line(0),
        column: rove_base::Utf8Column(0),
    };
    code.update(cx, |c, cx| {
        c.set_selection(Selection::caret(original_start), None, cx)
    });
    cx.simulate_input("public ");
    settle(cx);

    let snapshot_a = shown_text(&code, cx);
    let job = view.update(cx, |v, _| {
        v.editing
            .saves
            .borrow_mut()
            .begin_save(
                document,
                &rove_buffer::save::SaveRequest::default(),
                &rove_buffer::save::SaveOptions::default(),
                &mut v.shell.feedback,
                Instant::now(),
            )
            .unwrap()
    });

    // 保持首个保存任务挂起，直到新编辑已同步到代码视图和导航。
    code.update(cx, |c, cx| {
        c.set_selection(Selection::caret(original_start), None, cx)
    });
    code.update(cx, |c, cx| c.type_text("// newer\n", None, cx));
    settle(cx);
    let snapshot_b = shown_text(&code, cx);
    assert_ne!(snapshot_a, snapshot_b);
    let result = job.run();
    view.update(cx, |v, cx| v.finish_save(document, result, cx));
    settle(cx);

    assert_eq!(std::fs::read_to_string(&disk).unwrap(), snapshot_a);
    assert_eq!(shown_text(&code, cx), snapshot_b);
    assert!(active_tab(&view, cx, |_, tab| tab.dirty));
    let state = view
        .read_with(cx, |v, _| v.nav.router.buffers().get(path))
        .unwrap();
    assert_eq!(state.current_hash, None);
    assert_eq!(state.version, code.read_with(cx, |c, _| c.version()));
    assert_eq!(
        state
            .edits
            .old_to_new_nearest(rove_base::Position {
                line: Line(1),
                ..original_start
            })
            .line,
        Line(2)
    );

    view.update(cx, |v, cx| {
        v.command("workbench.action.closeActiveEditor", cx)
    });
    assert!(view.read_with(cx, |v, _| v.open_document(document).is_some()));
    assert!(view.read_with(cx, |v, _| v.shell.feedback.modal().is_some()));
    let key = format!("{}{}", ids::KEY_CLOSE, document.0);
    view.update(cx, |v, cx| {
        v.save_feedback_action(&key, ids::ACTION_CANCEL, cx)
    });

    save_action(cx, ids::SAVE);
    assert_eq!(std::fs::read_to_string(&disk).unwrap(), snapshot_b);
    assert!(!active_tab(&view, cx, |_, tab| tab.dirty));
    assert!(view.read_with(cx, |v, _| {
        v.nav
            .router
            .buffers()
            .get(path)
            .is_some_and(|state| state.current_hash.is_some())
    }));
}

#[gpui::test]
fn ctrl_n_opens_an_editable_untitled_document(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    // 焦点在工作台（键位服务把 `ctrl+n` 派发到焦点路径上，窗口根元素处理 `SaveAction`）。
    cx.update(|window, cx| window.focus(&view.read(cx).focus));
    save_action(cx, ids::NEW_UNTITLED);
    let resource = active_tab(&view, cx, |_, t| t.resource.clone());
    assert!(matches!(resource, Resource::Virtual(ref r) if r.contains("Untitled-1")));
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    assert!(code.read_with(cx, |c, _| c.is_editable()));
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    cx.simulate_input("hi");
    settle(cx);
    assert_eq!(shown_text(&code, cx), "hi");
    assert!(active_tab(&view, cx, |_, t| t.dirty));
    // 第二个未命名文档编号递增。
    save_action(cx, ids::NEW_UNTITLED);
    let resource = active_tab(&view, cx, |_, t| t.resource.clone());
    assert!(matches!(resource, Resource::Virtual(ref r) if r.contains("Untitled-2")));
}

#[gpui::test]
fn save_feedback_dispatches_retry_overwrite_and_close_in_the_background(cx: &mut TestAppContext) {
    use rove_buffer::save::{ReplaceFailPoint, WriteError, WriteOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let fx = Fixture::new();
    let disk = fx.file("notes.txt", "original\n");
    let (view, cx) = fx.open(cx);
    let failure = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let hook = {
        let failure = failure.clone();
        let attempts = attempts.clone();
        ReplaceFailPoint(Arc::new(move |attempt| {
            attempts.fetch_add(1, Ordering::SeqCst);
            match failure.load(Ordering::SeqCst) {
                1 => Some(WriteError::Busy { attempts: attempt }),
                2 => Some(WriteError::ReadOnly),
                _ => None,
            }
        }))
    };
    view.update(cx, |v, _| {
        *v.editing.saves.borrow_mut() = crate::save::SaveController::new(WriteOptions {
            busy_retries: 0,
            replace_fail_point: Some(hook),
            ..WriteOptions::default()
        });
    });
    let code = open_file(&view, cx, "notes.txt");
    let document = active_doc(&view, cx);

    for (mode, prefix, button) in [
        (1, ids::KEY_BUSY, ids::ACTION_RETRY),
        (2, ids::KEY_READ_ONLY, ids::ACTION_OVERWRITE),
        (0, ids::KEY_CLOSE, ids::ACTION_SAVE),
    ] {
        cx.simulate_input("x");
        settle(cx);
        failure.store(mode, Ordering::SeqCst);
        let key = format!("{prefix}{}", document.0);
        if mode == 0 {
            view.update(cx, |v, cx| {
                v.command("workbench.action.closeActiveEditor", cx)
            });
            assert!(view.read_with(cx, |v, _| v.shell.feedback.modal().is_some()));
        } else {
            save_action(cx, ids::SAVE);
            assert!(view.read_with(cx, |v, _| {
                v.shell
                    .feedback
                    .notifications()
                    .iter()
                    .any(|n| n.key.as_ref() == key)
            }));
        }

        let expected = shown_text(&code, cx);
        let before = attempts.load(Ordering::SeqCst);
        view.update(cx, |v, cx| v.save_feedback_action(&key, button, cx));
        // 测试执行器尚未调度后台任务，窗口仍可处理另一笔编辑。
        assert_eq!(attempts.load(Ordering::SeqCst), before);
        code.update(cx, |c, cx| c.type_text("y", None, cx));
        assert_ne!(shown_text(&code, cx), expected);
        failure.store(0, Ordering::SeqCst);
        settle(cx);

        assert_eq!(attempts.load(Ordering::SeqCst), before + 1);
        assert_eq!(std::fs::read_to_string(&disk).unwrap(), expected);
        assert!(view.read_with(cx, |v, _| v.open_document(document).is_some()));
        assert!(active_tab(&view, cx, |_, tab| tab.dirty));
    }

    let final_text = shown_text(&code, cx);
    let key = format!("{}{}", ids::KEY_CLOSE, document.0);
    view.update(cx, |v, cx| {
        v.save_feedback_action(&key, ids::ACTION_SAVE, cx)
    });
    assert!(view.read_with(cx, |v, _| v.open_document(document).is_some()));
    settle(cx);
    assert_eq!(std::fs::read_to_string(&disk).unwrap(), final_text);
    assert!(view.read_with(cx, |v, _| v.open_document(document).is_none()));
}

#[gpui::test]
fn close_confirmation_remains_actionable_during_an_existing_save(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    for (name, action, stays_open) in [
        ("save.txt", ids::ACTION_SAVE, false),
        ("cancel.txt", ids::ACTION_CANCEL, true),
        ("discard.txt", ids::ACTION_DONT_SAVE, false),
    ] {
        let disk = fx.file(name, "original\n");
        let code = open_file(&view, cx, name);
        cx.simulate_input("x");
        settle(cx);
        let document = active_doc(&view, cx);
        let expected = shown_text(&code, cx);
        let key = format!("{}{}", ids::KEY_CLOSE, document.0);
        view.update(cx, |v, cx| {
            v.start_save(document, rove_buffer::save::SaveRequest::default(), cx);
            v.command("workbench.action.closeActiveEditor", cx);
            assert_eq!(v.shell.feedback.modal().unwrap().key.as_ref(), key);
            v.shell.feedback.act(&key, action).unwrap();
        });
        settle(cx);
        assert_eq!(std::fs::read_to_string(&disk).unwrap(), expected);
        assert_eq!(
            view.read_with(cx, |v, _| v.open_document(document).is_some()),
            stays_open
        );
    }
}

#[gpui::test]
fn revert_during_save_does_not_drop_its_later_disk_result(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let disk = fx.file("notes.txt", "original\n");
    let (view, cx) = fx.open(cx);
    let code = open_file(&view, cx, "notes.txt");
    let document = active_doc(&view, cx);
    cx.simulate_input("x");
    settle(cx);
    let pending = shown_text(&code, cx);

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.start_save(document, rove_buffer::save::SaveRequest::default(), cx);
            v.save_command(ids::REVERT, window, cx);
        });
    });
    settle(cx);

    assert_eq!(std::fs::read_to_string(&disk).unwrap(), pending);
    assert!(active_tab(&view, cx, |_, tab| tab.dirty));
    assert_eq!(
        view.read_with(cx, |v, _| {
            v.editing
                .saves
                .borrow()
                .file(document)
                .unwrap()
                .disk_stamp()
                .unwrap()
                .hash
        }),
        rove_buffer::save::content_hash(pending.as_bytes())
    );
}

fn dirty_untitled(view: &Entity<Workbench>, cx: &mut VisualTestContext, text: &str) -> DocumentId {
    cx.update(|window, cx| window.focus(&view.read(cx).focus));
    save_action(cx, ids::NEW_UNTITLED);
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    cx.simulate_input(text);
    settle(cx);
    active_doc(view, cx)
}

fn save_from_close_prompt(
    view: &Entity<Workbench>,
    cx: &mut VisualTestContext,
    document: DocumentId,
) {
    let key = format!("{}{}", ids::KEY_CLOSE, document.0);
    view.update(cx, |v, _| {
        v.shell.feedback.act(&key, ids::ACTION_SAVE).unwrap()
    });
    settle(cx);
    assert!(cx.did_prompt_for_new_path());
}

#[gpui::test]
fn saving_an_untitled_tab_from_the_close_prompt_closes_it(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    let doc = dirty_untitled(&view, cx, "untitled");
    view.update(cx, |v, cx| {
        v.command("workbench.action.closeActiveEditor", cx)
    });
    save_from_close_prompt(&view, cx, doc);
    let saved = fx.folder.path().join("saved.txt");
    cx.simulate_new_path_selection(|_| Some(saved.clone()));
    settle(cx);
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "untitled");
    assert!(view.read_with(cx, |v, _| v.open_document(doc).is_none()));
}

#[gpui::test]
fn dirty_window_continues_after_saving_untitled_documents(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    let window = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            edit_host::attach_close_confirmation(v, window, cx)
        });
        window.window_handle()
    });
    let first = dirty_untitled(&view, cx, "first");
    let second = dirty_untitled(&view, cx, "second");
    assert!(!view.update(cx, |v, cx| v.request_window_close(cx)));

    save_from_close_prompt(&view, cx, first);
    let first_path = fx.folder.path().join("first.txt");
    cx.simulate_new_path_selection(|_| Some(first_path.clone()));
    settle(cx);
    assert_eq!(std::fs::read_to_string(first_path).unwrap(), "first");
    assert!(view.read_with(cx, |v, _| v.open_document(first).is_none()));
    assert!(view.read_with(cx, |v, _| v.open_document(second).is_some()));

    save_from_close_prompt(&view, cx, second);
    let second_path = fx.folder.path().join("second.txt");
    cx.simulate_new_path_selection(|_| Some(second_path.clone()));
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(second_path).unwrap(), "second");
    assert!(window.update(&mut cx.cx, |_, _, _| ()).is_err());
}

#[gpui::test]
fn cancelled_or_failed_untitled_save_keeps_the_document(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    let doc = dirty_untitled(&view, cx, "keep");
    view.update(cx, |v, cx| {
        v.command("workbench.action.closeActiveEditor", cx)
    });
    save_from_close_prompt(&view, cx, doc);
    cx.simulate_new_path_selection(|_| None);
    settle(cx);
    assert_eq!(active_doc(&view, cx), doc);
    assert!(active_tab(&view, cx, |_, tab| tab.dirty));

    // 回到编辑器后主动保存，不应带上已经取消的关闭动作。
    let code = view.read_with(cx, |v, _| v.code_view().clone());
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    settle(cx);
    save_action(cx, ids::SAVE);
    assert!(cx.did_prompt_for_new_path());
    let kept = fx.folder.path().join("kept.txt");
    cx.simulate_new_path_selection(|_| Some(kept.clone()));
    settle(cx);
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "keep");
    assert_eq!(active_doc(&view, cx), doc);

    let retry_doc = dirty_untitled(&view, cx, "retry");
    view.update(cx, |v, cx| {
        v.command("workbench.action.closeActiveEditor", cx)
    });
    save_from_close_prompt(&view, cx, retry_doc);
    let missing = fx.folder.path().join("missing").join("out.txt");
    cx.simulate_new_path_selection(|_| Some(missing));
    settle(cx);
    assert_eq!(active_doc(&view, cx), retry_doc);
    assert!(active_tab(&view, cx, |_, tab| tab.dirty));

    let key = format!("{}{}", ids::KEY_FAILED, retry_doc.0);
    view.update(cx, |v, _| {
        v.shell.feedback.act(&key, ids::ACTION_SAVE_AS).unwrap();
    });
    settle(cx);
    assert!(cx.did_prompt_for_new_path());
    let retried = fx.folder.path().join("retry.txt");
    cx.simulate_new_path_selection(|_| Some(retried.clone()));
    settle(cx);
    assert_eq!(std::fs::read_to_string(retried).unwrap(), "retry");
    assert!(view.read_with(cx, |v, _| v.open_document(retry_doc).is_none()));
}

#[gpui::test]
fn cancelling_a_close_save_does_not_leave_the_window_closing(cx: &mut TestAppContext) {
    use crate::feedback::FeedbackService;

    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    let window = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            edit_host::attach_close_confirmation(v, window, cx)
        });
        window.window_handle()
    });

    for show_error in [false, true] {
        let doc = dirty_untitled(&view, cx, "keep");
        assert!(!view.update(cx, |v, cx| v.request_window_close(cx)));
        save_from_close_prompt(&view, cx, doc);
        let missing = fx.folder.path().join("missing").join("out.txt");
        cx.simulate_new_path_selection(|_| show_error.then_some(missing));
        settle(cx);
        if show_error {
            let key = format!("{}{}", ids::KEY_FAILED, doc.0);
            view.update(cx, |v, _| v.shell.feedback.dismiss(&key).unwrap());
            settle(cx);
        }
        assert!(active_tab(&view, cx, |_, tab| tab.dirty));

        view.update(cx, |v, cx| {
            v.command("workbench.action.closeActiveEditor", cx)
        });
        save_from_close_prompt(&view, cx, doc);
        let saved = fx.folder.path().join(format!("kept-{show_error}.txt"));
        cx.simulate_new_path_selection(|_| Some(saved.clone()));
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "keep");
        assert!(window.update(&mut cx.cx, |_, _, _| ()).is_ok());
        assert!(view.read_with(cx, |v, _| v.open_document(doc).is_none()));
    }
}

#[gpui::test]
fn closing_a_dirty_tab_or_the_window_asks_first(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    fx.file("a.txt", "abc\n");
    let (view, cx) = fx.open(cx);
    let _code = open_file(&view, cx, "a.txt");
    cx.simulate_input("x");
    settle(cx);
    let doc = active_doc(&view, cx);

    // 窗口关闭按钮：有未保存的修改时不关，弹“保存 / 不保存 / 取消”。
    let close_now = view.update(cx, |v, cx| v.window_should_close(cx));
    assert!(!close_now);
    assert!(view.read_with(cx, |v, _| v.shell.feedback.modal().is_some()));
    let key = format!("{}{}", ids::KEY_CLOSE, doc.0);
    view.update(cx, |v, cx| {
        v.save_feedback_action(&key, ids::ACTION_CANCEL, cx)
    });
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.open_document(doc).is_some()),
        "取消：什么都不做"
    );

    // 关闭标签（ctrl+w）：同样先确认；“不保存”后标签关闭，磁盘不变。
    view.update(cx, |v, cx| {
        v.command("workbench.action.closeActiveEditor", cx)
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.open_document(doc).is_some()));
    view.update(cx, |v, cx| {
        v.save_feedback_action(&key, ids::ACTION_DONT_SAVE, cx)
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.open_document(doc).is_none()));
    assert_eq!(
        std::fs::read_to_string(fx.folder.path().join("a.txt")).unwrap(),
        "abc\n"
    );
}

#[gpui::test]
fn current_line_git_blame_tracks_edits_and_opens_commit_details(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let repo = git2::Repository::init(fx.folder.path()).unwrap();
    let path = std::path::Path::new("notes.txt");
    let commit_file = |text: &str, author: &str, message: &str| {
        fx.file("notes.txt", text);
        let mut index = repo.index().unwrap();
        index.add_path(path).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature =
            git2::Signature::new(author, "git@example.test", &git2::Time::new(0, 480)).unwrap();
        let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
        let parents: Vec<_> = parent.iter().collect();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .unwrap();
    };
    commit_file(
        "first\nsecond\n",
        "Ada",
        "Initial notes\n\nOriginal context.",
    );
    commit_file("first\nrevised\n", "Lin", "Revise notes\n\nMore context.");
    // A Windows checkout can use CRLF while the committed blob uses LF.
    fx.file("notes.txt", "first\r\nrevised\r\n");
    fx.file("untracked.txt", "untracked\n");

    let (view, cx) = fx.open(cx);
    let code = open_file(&view, cx, "notes.txt");
    let settle_blame = |cx: &mut VisualTestContext| {
        settle(cx);
        cx.executor().advance_clock(Duration::from_millis(300));
        settle(cx);
    };
    let select_line = |cx: &mut VisualTestContext, line| {
        code.update(cx, |code, cx| {
            code.set_selection(
                Selection::caret(rove_base::Position {
                    line: Line(line),
                    column: rove_base::Utf8Column(0),
                }),
                None,
                cx,
            );
        });
        settle(cx);
    };
    let label = |cx: &mut VisualTestContext| {
        code.read_with(cx, |code, _| code.blame_label().map(ToString::to_string))
    };

    settle_blame(cx);
    assert_eq!(label(cx).as_deref(), Some("Ada · Initial notes"));
    select_line(cx, 1);
    assert_eq!(label(cx).as_deref(), Some("Lin · Revise notes"));
    let annotation = cx
        .debug_bounds("line-blame")
        .expect("visible line annotation");
    cx.simulate_mouse_move(annotation.center(), None, gpui::Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    assert!(cx.debug_bounds("line-blame-details").is_some());

    cx.simulate_input("local ");
    assert_eq!(label(cx), None, "stale attribution cleared after typing");
    settle_blame(cx);
    assert_eq!(label(cx), None, "edited line has no commit");
    select_line(cx, 0);
    assert_eq!(label(cx).as_deref(), Some("Ada · Initial notes"));

    cx.simulate_keystrokes("enter");
    settle_blame(cx);
    assert_eq!(label(cx).as_deref(), Some("Ada · Initial notes"));
    select_line(cx, 0);
    assert_eq!(label(cx), None, "newly inserted line has no commit");

    let untracked = open_file(&view, cx, "untracked.txt");
    settle_blame(cx);
    assert_eq!(shown_text(&untracked, cx), "untracked\n");
    assert_eq!(label(cx), None);
    cx.simulate_mouse_move(annotation.center(), None, gpui::Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    assert!(cx
        .update(|window, _| window.debug_painted_tooltip())
        .is_none());
}

#[gpui::test]
fn open_editors_selects_existing_groups_and_confirms_dirty_close(cx: &mut TestAppContext) {
    use super::open_editors::Row;
    let fixture = Fixture::new();
    fixture.file("A/Same.cs", "class First {}");
    fixture.file("B/Same.cs", "class Second {}");
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        v.shell.override_setting("explorer.openEditors.visible", rove_base::Value::Number(9.0))
    });
    open_file(&view, cx, "A/Same.cs");
    cx.simulate_input("x");
    settle(cx);
    let (left, first, document) = view.read_with(cx, |v, _| {
        let tab = v.editor.active().current().unwrap();
        assert!(tab.dirty);
        (v.editor.focused, tab.id, tab.opened().unwrap().document.id)
    });
    open_file(&view, cx, "B/Same.cs");
    cx.simulate_keystrokes("ctrl-\\");
    settle(cx);
    let (right, shared) = view.read_with(cx, |v, _| {
        let right = v.editor.focused;
        assert_ne!(left, right);
        let second = &v.editor.groups[&left].tabs[1];
        let copy = v.editor.active().current().unwrap();
        assert_eq!(
            v.open_editor_rows(),
            [
                Row::Group(1),
                Row::Tab(left, 0, first),
                Row::Tab(left, 1, second.id),
                Row::Group(2),
                Row::Tab(right, 0, copy.id)
            ]
        );
        assert_ne!(
            v.disk_path(&v.editor.groups[&left].tabs[0].resource),
            v.disk_path(&second.resource)
        );
        assert_eq!(
            copy.opened().unwrap().document.id,
            second.opened().unwrap().document.id
        );
        (right, second.opened().unwrap().document.id)
    });
    let click = |cx: &mut VisualTestContext, selector| {
        let position = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(position, gpui::Modifiers::default());
        settle(cx);
    };
    for (selector, group) in [("open-editor-2", left), ("open-editor-4", right)] {
        click(cx, selector);
        view.read_with(cx, |v, _| {
            assert_eq!(v.editor.focused, group);
            assert_eq!(
                v.editor
                    .active()
                    .current()
                    .unwrap()
                    .opened()
                    .unwrap()
                    .document
                    .id,
                shared
            );
            assert_eq!(v.open_editor_rows().len(), 5);
        });
    }
    click(cx, "open-editor-close-1");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.shell.feedback.modal().unwrap().key.as_ref(),
            format!("{}{}", ids::KEY_CLOSE, document.0)
        );
        assert_eq!(v.editor.focused, right);
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.shell.feedback.modal().is_none());
        assert_eq!(v.editor.focused, right);
        assert!(v.editor.groups[&left].tab(first).unwrap().dirty);
        assert_eq!(v.open_editor_rows().len(), 5);
    });
    click(cx, "open-editor-close-2");
    view.read_with(cx, |v, _| {
        assert_eq!(v.editor.groups[&left].tabs.len(), 1);
        assert_eq!(
            v.editor
                .active()
                .current()
                .unwrap()
                .opened()
                .unwrap()
                .document
                .id,
            shared
        );
    });
}
