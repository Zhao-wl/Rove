//! #454 Real Unity samples; all editor actions use a disposable workspace.
use super::*;
use rove_lang_cs::overlay::L2View;
use rove_test_support::UnityProject;
use std::{fs, path::Path, time::Duration};

#[gpui::test]
fn v11_medium(cx: &mut TestAppContext) {
    check(UnityProject::Medium, "medium", cx);
}

#[gpui::test]
fn v11_large(cx: &mut TestAppContext) {
    check(UnityProject::Large, "large", cx);
}

fn check(which: UnityProject, size: &str, cx: &mut TestAppContext) {
    let Some(source) = which.path() else {
        eprintln!("已跳过：没有 {size} 工程");
        return;
    };
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let manifest = target.join(format!("454-{}.json", size.to_uppercase()));
    let idx = target.join(format!("nav-check/{size}.idx"));
    if !manifest.is_file() || !idx.is_file() {
        eprintln!("已跳过：{size} 需要本地样本清单和语义索引");
        return;
    }
    let samples: Vec<[String; 3]> = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
    let index = Arc::new(CsIndex::open(&idx).unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let copy = |rel: &str| {
        let rel = WorkspacePath::new(rel).unwrap();
        assert!(rel.as_str().starts_with("Assets/"));
        let file = source.join(rel.as_str()).canonicalize().unwrap();
        assert!(file.starts_with(source.canonicalize().unwrap()));
        let dest = root.join(rel.as_str());
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(dest, fs::read(file).unwrap()).unwrap();
    };
    let (asset, guid, script, at) = samples
        .iter()
        .find_map(|[asset, guid, script]| {
            let rel = WorkspacePath::new(asset).ok()?;
            let src = source.join(rel.as_str()).canonicalize().ok()?;
            if !src.starts_with(source.canonicalize().ok()?)
                || !matches!(src.extension()?.to_str()?, "prefab" | "asset" | "unity")
                || !script.ends_with(".cs")
            {
                return None;
            }
            let text = fs::read_to_string(src).ok()?;
            let text = text.trim_start_matches('\u{feff}');
            let (line, col) = text.lines().enumerate().find_map(|(i, s)| {
                s.contains("m_Script:")
                    .then(|| s.find(guid.as_str()).map(|j| (i, j)))
                    .flatten()
            })?;
            Some((asset, guid, script, pos(line as u64, col as u64)))
        })
        .expect("real MonoBehaviour reference");
    copy(asset);
    copy(script);
    copy(&format!("{script}.meta"));
    let (method_path, method) =
        sample_method(&index, &source).expect("real method with outgoing calls");
    copy(&method_path);
    let semantic = Arc::new(ManualSemantic::ready(index));
    let (view, cx) = cx.add_window_view(|_, cx| Workbench::new(root.into(), Instant::now(), cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.attach_semantic(Some(semantic), cx));
    settle(cx);
    open_file(&view, asset, cx);
    caret(&view, at, cx);
    let start = Instant::now();
    while !view.read_with(cx, |v, cx| {
        let Some(folder) = v.explorer.read(cx).operations_folder() else {
            return false;
        };
        v.nav.unity_guids.as_ref().is_some_and(|i| {
            matches!(
                i.lookup(folder, guid),
                Ok(rove_workspace::unity_guid::Lookup::Found(_))
            )
        })
    }) {
        assert!(start.elapsed() < Duration::from_secs(30), "GUID map");
        std::thread::sleep(Duration::from_millis(15));
        refresh(cx);
    }
    press("f12", cx);
    assert_eq!(
        active_resource(&view, cx),
        Resource::Workspace(WorkspacePath::new(script).unwrap())
    );
    press("alt-left", cx);
    assert_eq!(
        active_resource(&view, cx),
        Resource::Workspace(WorkspacePath::new(asset).unwrap())
    );
    eprintln!("{size}: asset -> script -> back OK");
    open_file(&view, &method_path, cx);
    caret(&view, method, cx);
    view.update(cx, |v, cx| {
        assert!(v.bookmark_command("rove.bookmarks.toggle", cx))
    });
    settle(cx);
    cx.update(|w, cx| {
        view.update(cx, |v, cx| {
            v.references_command(crate::references::registry::OUTGOING, w, cx)
        })
    });
    settle(cx);
    let (depth, children, pending, missing) = view.read_with(cx, |v, _| v.type_panel_state());
    assert_eq!((depth, pending, missing), (1, false, false));
    assert!(children > 0);
    eprintln!("{size}: outgoing groups {children}");
    open_file(&view, asset, cx);
    view.update(cx, |v, cx| {
        assert!(v.bookmark_command("rove.bookmarks.previous", cx))
    });
    settle(cx);
    assert_eq!(
        active_resource(&view, cx),
        Resource::Workspace(WorkspacePath::new(&method_path).unwrap())
    );
    assert_eq!(active_line(&view, cx), method.line.0);
    focus_code(&view, cx);
    press("ctrl-shift-f", cx);
    let search = view.read_with(cx, |v, _| v.search.clone());
    search.update(cx, |s, cx| s.set_query("m_Script", cx));
    let start = Instant::now();
    while search.read_with(cx, |s, _| s.completed_query().is_none()) {
        assert!(start.elapsed() < Duration::from_secs(20), "search");
        std::thread::sleep(Duration::from_millis(10));
        refresh(cx);
    }
    view.update(cx, |v, cx| {
        v.pin_search(cx);
        assert!(v.pins.search.active().is_some());
        v.close_pin(false, cx);
    });
    focus_code(&view, cx);
    press("ctrl-home", cx);
    cx.simulate_input("// Rove v1.1 acceptance\n");
    settle(cx);
    view.update(cx, |v, cx| {
        assert!(v.compare_command(crate::explorer::registry::COMPARE_SAVED, &[], cx))
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.comparison.has_changes()));
    let point = cx.debug_bounds("compare.close").unwrap().center();
    cx.simulate_click(point, gpui::Modifiers::default());
    settle(cx);
    focus_code(&view, cx);
    press("ctrl-s", cx);
    let saved = fs::read_to_string(root.join(&method_path)).unwrap();
    assert!(saved
        .trim_start_matches('\u{feff}')
        .starts_with("// Rove v1.1 acceptance"));
    assert!(!fs::read_to_string(source.join(&method_path))
        .unwrap()
        .contains("// Rove v1.1 acceptance"));
    eprintln!("{size}: bookmark, pinned search, dirty compare and save on copy OK");
}

fn sample_method(index: &CsIndex, root: &Path) -> Option<(String, Position)> {
    let merged = L2View::new(index, None);
    for file in 0..index.files().len() as u32 {
        let Some(rel) = index.file_path(file) else {
            continue;
        };
        if !rel.starts_with("Assets/")
            || !rel.ends_with(".cs")
            || !root
                .join(rel)
                .metadata()
                .is_ok_and(|m| m.len() < 128 * 1024)
        {
            continue;
        }
        for i in index.file_occurrences(file) {
            let site = index.occurrence(i)?;
            let record = index.usage_record(i)?;
            let Some((caller, _)) = record.bind(&site, merged.symbol_count())?.call() else {
                continue;
            };
            if merged.kind(caller) != Some(rove_lang_cs::router::testing::KIND_METHOD) {
                continue;
            }
            if let Some(def) = merged
                .definitions(caller)
                .into_iter()
                .find(|def| def.file == file)
            {
                return Some((rel.to_owned(), pos(u64::from(def.line), def.col.0)));
            }
        }
    }
    None
}
