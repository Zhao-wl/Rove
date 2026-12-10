//! #410：应用退出时记录仍打开的工程，供下次无参启动使用。

use gpui::{App, Context, Global, Window, WindowId};
use rove_config::{Key, Scope, Settings};
use std::{
    future::ready,
    path::{Path, PathBuf},
};

use super::{LayoutStore, Workbench};
use crate::welcome::startup::Startup;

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
        let _ = handle.update(cx, |view, window, _| {
            view.shell.record_window(window);
            view.shell.save_now();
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
