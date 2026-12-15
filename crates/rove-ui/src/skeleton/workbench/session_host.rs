//! #410：应用退出时记录仍打开的工程，供下次无参启动使用。

use gpui::{App, Context, Global, Window, WindowId};
use rove_base::Resource;
use rove_config::{Key, Scope, Settings};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::{
    future::ready,
    path::{Path, PathBuf},
};

use super::{LayoutStore, Workbench};
use crate::{
    documents::{OpenOptions, Presentation},
    editors::settings::{is_markdown_preview, EditorKind},
    search::view::SearchSession,
    welcome::startup::Startup,
};

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct WorkbenchSession {
    tabs: Vec<SavedTab>,
    active: Option<usize>,
    search: SearchSession,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedTab {
    path: PathBuf,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    markdown_preview: bool,
    #[serde(default)]
    source: bool,
}

impl Workbench {
    pub(super) fn save_workbench_session(&self, cx: &App) {
        let Some(path) = &self.workbench_session_path else {
            return;
        };
        let mut session = WorkbenchSession {
            search: self.search.read(cx).session(cx),
            ..Default::default()
        };
        let mut seen = HashMap::new();
        for group in self.editor.layout.order() {
            let pane = &self.editor.groups[&group];
            for tab in &pane.tabs {
                let Some(path) = self
                    .disk_path(&tab.resource)
                    .filter(|path| path.is_absolute())
                else {
                    continue;
                };
                let markdown_preview = is_markdown_preview(&tab.kind);
                let key = (rove_buffer::save::path_key(&path), markdown_preview);
                let index = *seen.entry(key).or_insert_with(|| {
                    let index = session.tabs.len();
                    session.tabs.push(SavedTab {
                        path,
                        pinned: tab.pinned,
                        markdown_preview,
                        source: tab.kind == EditorKind::Text,
                    });
                    index
                });
                if group == self.editor.focused && pane.active == Some(tab.id) {
                    session.active = Some(index);
                }
            }
        }
        let result = serde_json::to_value(session)
            .map_err(std::io::Error::other)
            .and_then(|snapshot| crate::shell::layout::write_json(path, &snapshot));
        if let Err(error) = result {
            eprintln!("workbench session: {error}");
        }
    }

    pub(super) fn restore_workbench_session(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if !self.has_folder {
            return;
        }
        self.workbench_session_path = path;
        let Some(session) = self
            .workbench_session_path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<WorkbenchSession>(&bytes).ok())
        else {
            return;
        };
        self.search
            .update(cx, |search, cx| search.restore_session(session.search, cx));

        let group = self.editor.focused;
        // 热退出已提交脏文件的打开请求。复用对应标签，保留未保存的内容。
        let mut existing: HashMap<_, _> = self.editor.groups[&group]
            .tabs
            .iter()
            .filter_map(|tab| {
                self.disk_path(&tab.resource).map(|path| {
                    (
                        (
                            rove_buffer::save::path_key(&path),
                            is_markdown_preview(&tab.kind),
                        ),
                        tab.id,
                    )
                })
            })
            .collect();
        let mut order = HashMap::new();
        let mut active = None;
        for (index, saved) in session.tabs.into_iter().enumerate() {
            let key = (
                rove_buffer::save::path_key(&saved.path),
                saved.markdown_preview,
            );
            let tab = if let Some(id) = existing.get(&key) {
                *id
            } else {
                if !saved.path.is_absolute() || !saved.path.is_file() {
                    continue;
                }
                let resource = self
                    .workspace_relative(&saved.path)
                    .map_or(Resource::File(saved.path), Resource::Workspace);
                let options = OpenOptions {
                    preview_tab: false,
                    preserve_focus: true,
                    presentation: if saved.markdown_preview {
                        Presentation::Preview
                    } else if saved.source {
                        Presentation::Source
                    } else {
                        Presentation::Default
                    },
                    ..Default::default()
                };
                let Ok(tab) = self.editor.open_for_workspace_restore(resource, options) else {
                    continue;
                };
                existing.insert(key, tab);
                tab
            };
            order.entry(tab).or_insert((index, saved.pinned));
            if Some(index) == session.active {
                active = Some(tab);
            }
        }

        let pane = self.editor.groups.get_mut(&group).unwrap();
        for tab in &mut pane.tabs {
            if let Some((_, pinned)) = order.get(&tab.id) {
                tab.pinned = *pinned;
            }
        }
        // 已固定的标签仍在前面。未出现在会话中的热退出标签放在末尾。
        pane.tabs.sort_by_key(|tab| {
            (
                !tab.pinned,
                order.get(&tab.id).map_or(usize::MAX, |entry| entry.0),
            )
        });
        if let Some(id) = active {
            self.editor.activate(group, id, false);
            self.keep_workspace_session_active_tab();
        }
        self.sync_views(cx);
    }
}

#[derive(Default)]
struct WorkspaceSession {
    // 最近激活的窗口排在前面，作为单窗口恢复时的首选。
    folders: Vec<(WindowId, PathBuf)>,
}

impl Global for WorkspaceSession {}

pub(super) fn restore(startup: Startup, path: &Path, settings: &dyn Settings) -> Startup {
    let mode = Key::<String>::new("window.restoreWindows")
        .read(settings, &Scope::default())
        .unwrap_or_default();
    restore_with_mode(startup, path, &mode)
}

fn restore_with_mode(mut startup: Startup, path: &Path, mode: &str) -> Startup {
    if !startup.is_empty_window() || mode == "none" {
        return startup;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return startup;
    };
    let Ok(folders) = serde_json::from_slice::<Vec<PathBuf>>(&bytes) else {
        return startup;
    };
    let mut keys = std::collections::HashSet::new();
    let mut available = folders.into_iter().filter(|folder| {
        // read_dir 也检查列目录的权限。只对无参启动时保留的工程执行。
        folder.is_absolute()
            && keys.insert(crate::shell::layout::workspace_key(folder))
            && std::fs::read_dir(folder).is_ok()
    });
    startup.folder = available.next();
    if mode != "one" {
        startup.extra_folders = available.collect();
    }
    startup
}

pub(super) fn state_path() -> Option<PathBuf> {
    LayoutStore::for_workspace(Path::new("")).workspace_session_path()
}

pub(super) fn install(path: PathBuf, cx: &mut App) {
    cx.set_global(WorkspaceSession::default());
    cx.on_window_closed(|cx| {
        let windows = cx.windows();
        // 关掉最后一个窗口即退出应用，保留它刚才的工程。其余关窗只从本次会话移除。
        if !windows.is_empty() {
            cx.global_mut::<WorkspaceSession>()
                .folders
                .retain(|(id, _)| windows.iter().any(|window| window.window_id() == *id));
        }
    })
    .detach();
    cx.on_app_quit(move |cx| {
        let folders: Vec<_> = cx
            .global::<WorkspaceSession>()
            .folders
            .iter()
            .map(|(_, folder)| folder)
            .collect();
        let saved = serde_json::to_value(folders)
            .map_err(std::io::Error::other)
            .and_then(|value| crate::shell::layout::write_json(&path, &value));
        if let Err(error) = saved {
            eprintln!("workspace session: {error}");
        }
        ready(())
    })
    .detach();
}

pub(super) fn track_window(view: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if !view.has_folder || !cx.has_global::<WorkspaceSession>() {
        return;
    }
    let id = window.window_handle().window_id();
    cx.global_mut::<WorkspaceSession>()
        .folders
        .push((id, view.root.clone()));
    cx.observe_window_activation(window, move |_, window, cx| {
        if window.is_window_active() {
            let folders = &mut cx.global_mut::<WorkspaceSession>().folders;
            if let Some(index) = folders.iter().position(|(candidate, _)| *candidate == id) {
                folders[..=index].rotate_right(1);
            }
        }
    })
    .detach();
}

pub(super) fn quit(cx: &mut App) {
    let windows = cx.windows();
    let mut workbenches = windows
        .iter()
        .filter_map(|window| window.downcast::<Workbench>());
    if !workbenches.all(|handle| {
        handle
            .update(cx, |view, window, cx| {
                if view.confirm_application_quit(cx) {
                    true
                } else {
                    window.activate_window();
                    false
                }
            })
            .unwrap_or(true)
    }) {
        return;
    }
    for handle in windows
        .iter()
        .filter_map(|window| window.downcast::<Workbench>())
    {
        let _ = handle.update(cx, |view, window, cx| {
            view.shell.record_window(window);
            view.shell.save_now();
            view.save_workbench_session(cx);
            view.mark_hot_exit_clean();
        });
    }
    cx.quit();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, TestAppContext, WindowHandle};
    use std::time::Instant;

    fn open(app: &TestAppContext, root: &Path) -> WindowHandle<Workbench> {
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| {
                    let mut view = Workbench::new(root.to_path_buf(), Instant::now(), cx);
                    super::super::edit_host::attach_close_confirmation(&mut view, window, cx);
                    view
                })
            })
            .unwrap()
        })
    }

    fn open_with_store(
        app: &TestAppContext,
        root: &Path,
        store: LayoutStore,
    ) -> WindowHandle<Workbench> {
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| {
                    let mut view = Workbench::with_settings(
                        root.to_path_buf(),
                        Instant::now(),
                        store,
                        crate::app_settings::defaults_only(),
                        cx,
                    )
                    .unwrap();
                    super::super::edit_host::attach_close_confirmation(&mut view, window, cx);
                    view.open_startup_editor(cx);
                    view
                })
            })
            .unwrap()
        })
    }

    #[gpui::test]
    fn workbench_session_restores_tabs_and_search_after_reopen(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let store = LayoutStore::with_base(Some(data.path().into()), project.path());
        for name in ["First.txt", "Gone.txt", "Last.txt"] {
            std::fs::write(project.path().join(name), name).unwrap();
        }
        let search = || SearchSession {
            query: "Player".into(),
            includes: "*.cs, ./Assets".into(),
            excludes: "Tests".into(),
            toggles: crate::search::view::Toggles {
                case_sensitive: true,
                whole_word: true,
                regex: true,
                use_exclude_settings: false,
            },
            replace_open: true,
            preserve_case: true,
        };

        let mut app = cx.new_app();
        let window = open_with_store(&app, project.path(), store.clone());
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    for name in ["First.txt", "Gone.txt", "Last.txt"] {
                        view.open_documents()
                            .open(
                                Resource::Workspace(rove_base::WorkspacePath::new(name).unwrap()),
                                OpenOptions {
                                    preview_tab: false,
                                    ..Default::default()
                                },
                                rove_base::Cancellation::default(),
                            )
                            .unwrap();
                    }
                    let group = view.editor.focused;
                    let first = view.editor.groups[&group]
                        .tabs
                        .iter()
                        .find(|tab| {
                            view.disk_path(&tab.resource)
                                .is_some_and(|p| p.ends_with("First.txt"))
                        })
                        .unwrap()
                        .id;
                    view.editor.pin(group, first, true);
                    view.editor.activate(group, first, false);
                    view.search
                        .update(cx, |view, cx| view.restore_session(search(), cx));
                })
                .unwrap();
        });
        app.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    assert!(view.request_window_close(cx));
                    window.remove_window();
                })
                .unwrap();
        });
        app.quit();
        std::fs::remove_file(project.path().join("Gone.txt")).unwrap();

        let mut reopened = cx.new_app();
        let window = open_with_store(&reopened, project.path(), store);
        let other_window = open_with_store(
            &reopened,
            other.path(),
            LayoutStore::with_base(Some(data.path().into()), other.path()),
        );
        reopened.run_until_parked();
        reopened.read(|cx| {
            let view = window.read(cx).unwrap();
            let group = &view.editor.groups[&view.editor.focused];
            assert_eq!(group.tabs.len(), 2);
            assert!(group.tabs.iter().all(|tab| tab.opened().is_some()));
            assert_eq!(
                group
                    .tabs
                    .iter()
                    .map(|tab| view.disk_path(&tab.resource).unwrap())
                    .collect::<Vec<_>>(),
                [
                    project.path().join("First.txt"),
                    project.path().join("Last.txt")
                ]
            );
            assert!(group.tabs[0].pinned);
            assert_eq!(
                view.open_editor_rows(),
                group
                    .tabs
                    .iter()
                    .enumerate()
                    .map(
                        |(i, tab)| crate::skeleton::workbench::open_editors::Row::Tab(
                            view.editor.focused,
                            i,
                            tab.id
                        )
                    )
                    .collect::<Vec<_>>()
            );
            assert_eq!(group.active, Some(group.tabs[0].id));
            let saved_search = view.search.read(cx);
            assert_eq!(saved_search.session(cx), search());
            assert!(matches!(
                saved_search.state(),
                crate::search::view::State::Idle
            ));
            let other_view = other_window.read(cx).unwrap();
            assert!(other_view
                .editor
                .groups
                .values()
                .flat_map(|group| &group.tabs)
                .all(|tab| other_view.disk_path(&tab.resource).is_none()));
            assert_eq!(
                other_view.search.read(cx).session(cx),
                SearchSession::default()
            );
        });
        reopened.quit();
    }

    #[gpui::test]
    fn session_restores_the_last_window_after_it_closes(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let session = data.path().join("workspace-session.json");
        let project = tempfile::tempdir().unwrap();
        let app = cx.new_app();
        app.update(|cx| install(session.clone(), cx));
        let window = open(&app, project.path());

        app.update(|cx| {
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            assert!(cx.windows().is_empty());
        });
        app.quit();

        let settings = crate::app_settings::defaults_only();
        let startup = restore(
            crate::welcome::startup::plan([]),
            &session,
            settings.as_ref(),
        );
        assert_eq!(startup.folder.as_deref(), Some(project.path()));
        let restarted = cx.new_app();
        let restored_window = open(&restarted, startup.folder.as_deref().unwrap());
        restarted.read(|cx| assert_eq!(restored_window.read(cx).unwrap().root, project.path()));
        restarted.quit();

        let explicit = tempfile::tempdir().unwrap();
        let startup = crate::welcome::startup::plan([explicit.path().as_os_str().to_owned()]);
        let startup = restore_with_mode(startup, &session, "all");
        assert_eq!(startup.folder.as_deref(), Some(explicit.path()));
        assert!(startup.extra_folders.is_empty());

        let missing = data.path().join("missing.cs");
        let startup = crate::welcome::startup::plan([missing.into_os_string()]);
        let expected = startup.clone();
        assert_eq!(restore_with_mode(startup, &session, "all"), expected);
    }

    #[gpui::test]
    fn application_exit_restores_only_open_and_accessible_folders(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let session = data.path().join("workspace-session.json");
        let closed = tempfile::tempdir().unwrap();
        let missing = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let app = cx.new_app();
        app.update(|cx| install(session.clone(), cx));
        let closed_window = open(&app, closed.path());
        open(&app, missing.path());
        open(&app, first.path());
        open(&app, second.path());
        open(&app, first.path());
        app.update(|cx| {
            closed_window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
        });
        app.update(quit);
        app.quit();
        missing.close().unwrap();

        let restored = restore_with_mode(Startup::default(), &session, "all");
        assert_eq!(restored.folder.as_deref(), Some(first.path()));
        assert_eq!(restored.extra_folders, [second.path().to_path_buf()]);
        let one = restore_with_mode(Startup::default(), &session, "one");
        assert_eq!(one.folder.as_deref(), Some(first.path()));
        assert!(one.extra_folders.is_empty());
        assert!(restore_with_mode(Startup::default(), &session, "none").is_empty_window());

        first.close().unwrap();
        second.close().unwrap();
        assert!(restore_with_mode(Startup::default(), &session, "all").is_empty_window());
        std::fs::write(&session, "invalid json").unwrap();
        assert!(restore_with_mode(Startup::default(), &session, "all").is_empty_window());
    }
}
