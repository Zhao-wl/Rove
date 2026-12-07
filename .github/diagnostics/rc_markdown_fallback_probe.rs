//! Native Windows control and missing-runtime probe. Build as a rove-ui example.
use gpui::{prelude::*, App, Application, WindowOptions};
use rove_base::{Cancellation, Resource, WorkspacePath};
use rove_config::{Settings, SettingsOptions, SettingsService};
use rove_ui::{
    documents::{OpenOptions, OpenSource},
    markdown::registry::{ACTION_DOWNLOAD_PAGE, RUNTIME_MISSING},
    shell::{layout::LayoutStore, ShellHost},
    skeleton::Workbench,
};
use serde_json::json;
use std::{
    borrow::Cow,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const FIRST: &str = "# First Markdown file\n\nA control paragraph.\n";
const SECOND: &str = "# Second Markdown file\n\nA different, longer second paragraph.\n";

fn main() {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().expect("isolated workspace path"))
        .canonicalize()
        .expect("existing isolated workspace");
    let missing = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("missing") => true,
        Some("control") => false,
        _ => panic!("expected missing or control"),
    };
    assert_eq!(
        std::env::var_os("ROVE_WEBVIEW_BROWSER_FOLDER").is_some(),
        missing,
        "the browser-folder override must be exclusive to the negative case"
    );
    if missing {
        let folder = PathBuf::from(std::env::var_os("ROVE_WEBVIEW_BROWSER_FOLDER").unwrap());
        assert!(folder.is_absolute() && !folder.exists());
    }
    std::fs::write(root.join("First.md"), FIRST).unwrap();
    std::fs::write(root.join("Second.md"), SECOND).unwrap();
    let user = root.join("user");
    std::fs::create_dir(&user).unwrap();
    std::fs::write(
        user.join("settings.json"),
        r#"{"rove.index.enabled":false,"rove.update.mode":"none","rove.markdown.allowRemoteResources":false}"#,
    )
    .unwrap();
    let mut options = SettingsOptions::new(&user, user.join("backup"));
    options.watch = None;
    let settings: Arc<dyn Settings> = Arc::new(SettingsService::open(
        options,
        rove_ui::app_settings::registry().unwrap(),
    ));

    let success = Arc::new(AtomicBool::new(false));
    let status = success.clone();
    rove_ui::markdown::prepare_hwnd_hosting();
    Application::new().run(move |cx: &mut App| {
        let _ = cx.text_system().add_fonts(vec![Cow::Borrowed(rove_ui::shell::icons::FONT)]);
        rove_ui::keys::init(cx);
        let window = cx
            .open_window(WindowOptions { focus: false, ..Default::default() }, |window, cx| {
                cx.new(|cx| {
                    let mut view = Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx).unwrap();
                    rove_ui::shell::Shell::attach_window(&mut view, window, cx);
                    view
                })
            })
            .unwrap();
        cx.spawn(async move |cx| {
            let executor = cx.background_executor().clone();
            let mut proved = 0;
            for (path, content) in [("First.md", FIRST), ("Second.md", SECOND)] {
                let resource = Resource::Workspace(WorkspacePath::new(path).unwrap());
                window.update(cx, |view, _, cx| {
                    view.open_documents().open(
                        resource.clone(),
                        OpenOptions { source: OpenSource::Explorer, preview_tab: false, ..Default::default() },
                        Cancellation::default(),
                    ).unwrap();
                    cx.notify();
                }).unwrap();
                let deadline = Instant::now() + Duration::from_secs(90);
                while Instant::now() < deadline {
                    let (ready, evidence) = window.update(cx, |view, _, cx| {
                        let active = view.active_document();
                        let matches_resource = view.open_documents().find(&resource).is_some_and(|doc| Some(doc.id) == active);
                        let preview = view.markdown_snapshot();
                        let text_matches = view.code_view().read(cx).text().is_some_and(|text| text.byte_len() == content.len() as u64);
                        let notices: Vec<_> = view.shell().feedback.notifications().iter()
                            .filter(|note| note.key.as_ref() == RUNTIME_MISSING).collect();
                        let once = notices.len() == 1 && notices[0].count == 1;
                        let action_available = once && notices[0].actions.iter().any(|action| action.id.as_ref() == ACTION_DOWNLOAD_PAGE);
                        let ready = matches_resource && if missing {
                            preview.runtime_missing && !preview.rendered && text_matches && action_available
                                && view.visible_markdown_preview_groups().is_empty()
                        } else {
                            preview.rendered && !preview.runtime_missing && notices.is_empty()
                        };
                        (ready, json!({"file": path, "runtimeMissing": preview.runtime_missing, "rendered": preview.rendered,
                                       "sourceTextMatches": text_matches, "notifications": notices.len(),
                                       "notifiedOnce": once, "downloadAction": action_available}))
                    }).unwrap();
                    if ready {
                        println!("{evidence}");
                        proved += 1;
                        break;
                    }
                    executor.timer(Duration::from_millis(100)).await;
                }
                if !missing || proved == 0 { break; }
            }
            status.store(proved == if missing { 2 } else { 1 }, Ordering::Relaxed);
            cx.update(|app| app.quit()).ok();
        }).detach();
    });
    assert!(
        success.load(Ordering::Relaxed),
        "the native probe did not meet the scenario assertions"
    );
}
