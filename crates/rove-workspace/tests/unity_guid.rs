use rove_base::{Cancellation, Error, Value, WorkspacePath};
use rove_workspace::{
    unity_guid::{GuidIndex, Lookup},
    Folder, RuleSet, WorkspaceConfig,
};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const A: &str = "0123456789abcdef0123456789abcdef";
const B: &str = "11111111111111111111111111111111";

fn asset(root: &Path, name: &str, id: &str) {
    fs::write(root.join(name), "asset").unwrap();
    fs::write(
        root.join(format!("{name}.meta")),
        format!("\u{feff}fileFormatVersion: 2\r\nguid: {id}\r\nImporter:\r\n  guid: {B}\r\n"),
    )
    .unwrap();
}

#[track_caller]
fn wait(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(25),
            "GUID index did not converge"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn found(s: &str) -> Lookup {
    Lookup::Found(WorkspacePath::new(s).unwrap())
}

#[test]
fn visible_to_index_but_explicit_exclusions_or_dangling_meta_never_resolve() {
    let dir = tempfile::tempdir().unwrap();
    asset(dir.path(), "甲.cs", A);
    asset(dir.path(), "hidden.asset", A);
    asset(dir.path(), "excluded.asset", B);
    fs::write(dir.path().join("orphan.meta"), format!("guid: {B}")).unwrap();
    fs::write(dir.path().join("no-guid"), "").unwrap();
    fs::write(
        dir.path().join("no-guid.meta"),
        format!("Importer:\n  guid: {B}\n"),
    )
    .unwrap();
    let mut config = WorkspaceConfig::default().without_watching();
    config.exclude = RuleSet::from_value(&Value::Object(Arc::new(
        [
            ("**/hidden.asset.meta".into(), Value::Bool(true)),
            ("**/excluded.asset".into(), Value::Bool(true)),
        ]
        .into_iter()
        .collect(),
    )))
    .unwrap();
    let folder = Folder::scan_root(dir.path(), config).unwrap();
    let cancel = Cancellation::default();
    let index = GuidIndex::start(&folder, &cancel).unwrap();
    wait(|| index.indexed_paths(&folder).is_ok());
    assert_eq!(index.indexed_paths(&folder).unwrap(), 1);
    assert_eq!(
        index.lookup(&folder, &A.to_uppercase()).unwrap(),
        found("甲.cs")
    );
    assert_eq!(index.lookup(&folder, B).unwrap(), Lookup::Missing);
    for invalid in [
        "abcd",
        "00000000000000000000000000000000",
        "+123456789abcdef0123456789abcdef",
    ] {
        assert!(matches!(
            index.lookup(&folder, invalid),
            Err(Error::InvalidInput)
        ));
    }
    let other = tempfile::tempdir().unwrap();
    let switched =
        Folder::scan_root(other.path(), WorkspaceConfig::default().without_watching()).unwrap();
    assert!(matches!(index.lookup(&switched, A), Err(Error::NotReady)));
    cancel.cancel();
    assert!(matches!(index.lookup(&folder, A), Err(Error::Cancelled)));
    assert!(matches!(
        GuidIndex::start(&folder, &cancel),
        Err(Error::Cancelled)
    ));
}

#[test]
fn watcher_invalidates_renames_rewrites_duplicates_and_removals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = Folder::start(root, WorkspaceConfig::default()).unwrap();
    let index = GuidIndex::start(&folder, &Cancellation::default()).unwrap();
    wait(|| folder.watching() && index.indexed_paths(&folder).ok() == Some(0));
    asset(root, "a.cs", A);
    wait(|| index.lookup(&folder, A).ok() == Some(found("a.cs")));
    asset(root, "b.cs", A);
    wait(|| index.lookup(&folder, A).ok() == Some(Lookup::Ambiguous));
    fs::write(root.join("b.cs.meta"), format!("guid: {B}\n")).unwrap();
    wait(|| {
        index.lookup(&folder, A).ok() == Some(found("a.cs"))
            && index.lookup(&folder, B).ok() == Some(found("b.cs"))
    });
    fs::rename(root.join("a.cs"), root.join("c.cs")).unwrap();
    fs::rename(root.join("a.cs.meta"), root.join("c.cs.meta")).unwrap();
    wait(|| index.lookup(&folder, A).ok() == Some(found("c.cs")));
    fs::remove_file(root.join("c.cs")).unwrap();
    wait(|| index.lookup(&folder, A).ok() == Some(Lookup::Missing));
    fs::remove_file(root.join("b.cs.meta")).unwrap();
    wait(|| index.lookup(&folder, B).ok() == Some(Lookup::Missing));
    folder.cancel();
}

// Run with --release --ignored --nocapture and ROVE_TEST_UNITY_LARGE.
// Set ROVE_GUID_SCAN_ONLY=1 for a process peak baseline using the same workspace.
#[test]
#[ignore = "large project GUID build and memory measurement"]
fn large_project_guid_build() {
    use rove_test_support::UnityProject;
    let root = rove_test_support::require_unity_project!(UnityProject::Large);
    let start = Instant::now();
    let folder = Folder::scan_root(root, WorkspaceConfig::default().without_watching()).unwrap();
    let scan = start.elapsed();
    eprintln!("scan_ms={:.2}", scan.as_secs_f64() * 1000.);
    if std::env::var("ROVE_GUID_SCAN_ONLY").as_deref() == Ok("1") {
        return;
    }
    let start = Instant::now();
    let index = GuidIndex::start(&folder, &Cancellation::default()).unwrap();
    let spawn = start.elapsed();
    let count = loop {
        match index.indexed_paths(&folder) {
            Ok(n) => break n,
            Err(Error::NotReady) if start.elapsed() < Duration::from_secs(600) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            other => panic!("GUID index did not become ready: {other:?}"),
        }
    };
    assert!(count > 0);
    eprintln!(
        "start_ms={:.3} ready_ms={:.2} mapped={count}",
        spawn.as_secs_f64() * 1000.,
        start.elapsed().as_secs_f64() * 1000.
    );
}

#[test]
fn parallel_build_keeps_collisions_and_cancels_without_partial_publication() {
    let dir = tempfile::tempdir().unwrap();
    for i in 1..=520 {
        asset(dir.path(), &format!("id-{i:04}.cs"), &format!("{i:032x}"));
    }
    asset(dir.path(), "duplicate.cs", &format!("{:032x}", 1));
    let folder =
        Folder::scan_root(dir.path(), WorkspaceConfig::default().without_watching()).unwrap();
    let cancel = Cancellation::default();
    let first = GuidIndex::start(&folder, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        first.indexed_paths(&folder),
        Err(Error::Cancelled)
    ));
    let index = GuidIndex::start(&folder, &Cancellation::default()).unwrap();
    wait(|| index.indexed_paths(&folder).ok() == Some(521));
    assert_eq!(
        index.lookup(&folder, &format!("{:032x}", 1)).unwrap(),
        Lookup::Ambiguous
    );
    assert_eq!(
        index.lookup(&folder, &format!("{:032x}", 520)).unwrap(),
        found("id-0520.cs")
    );
}
