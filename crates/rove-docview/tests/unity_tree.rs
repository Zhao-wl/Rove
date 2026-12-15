use rove_base::{Cancellation, Result, Task, Version};
use rove_docview::{structure::ParsedStructure, Structure, StructureNode};
use std::{
    path::Path,
    sync::Arc,
    task::{Context, Poll, Waker},
};

fn ready<T>(mut task: Task<T>) -> Result<T> {
    match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("expected synchronous fixture"),
    }
}
fn scene(src: &str) -> ParsedStructure {
    ParsedStructure::parse_asset(
        Path::new("A.unity"),
        Version(1),
        src.into(),
        5000,
        &Cancellation::default(),
    )
    .unwrap()
}
fn children(s: &ParsedStructure, node: &StructureNode) -> Arc<[StructureNode]> {
    ready(s.children(node.id, Version(1), Cancellation::default())).unwrap()
}

#[test]
fn noncontiguous_child_and_component_documents_follow_their_owners() {
    let src="--- !u!1 &1\nGameObject:\n  m_Name: Child\n--- !u!224 &2\nRectTransform:\n  m_GameObject: {fileID: 1}\n  m_Father: {fileID: 4}\n--- !u!1 &3\nGameObject:\n  m_Name: Parent\n--- !u!4 &4\nTransform:\n  m_GameObject: {fileID: 3}\n  m_Father: {fileID: 0}\n--- !u!9999 &5\nVendorComponent:\n  m_GameObject: {fileID: 1}\n  lost: {fileID: 900}\n";
    let s = scene(src);
    let roots = s.roots().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(&*roots[0].symbol.name, "Parent");
    let kids = children(&s, &roots[0]);
    assert_eq!(kids.len(), 2);
    let child = &kids[0];
    assert_eq!(&*child.symbol.name, "Child");
    assert!(child.children.is_none());
    let components = children(&s, child);
    assert_eq!(&*components[0].symbol.name, "RectTransform");
    assert_eq!(&*components[1].symbol.name, "VendorComponent");
    assert!(components[1].value_preview.contains('⚠'));
    let c = Cancellation::default();
    assert_eq!(
        s.node_at(components[1].symbol.selection.start(), &c)
            .unwrap()
            .unwrap()
            .id,
        components[1].id
    );
    assert_eq!(s.unity_parent(components[1].id), Some(child.id));
    assert_eq!(
        s.node_for_path("&2", &c).unwrap().unwrap().id,
        components[0].id
    );
    assert!(s.value(child.id).unwrap().contains("m_Name: Child"));
    c.cancel();
    assert!(matches!(
        ready(s.children(child.id, Version(1), c)),
        Err(rove_base::Error::Cancelled)
    ));
}

#[test]
fn cycle_orphan_and_nested_prefab_do_not_expand_external_objects() {
    let s=scene("--- !u!1 &10\nGameObject:\n  m_Name: Loop\n--- !u!4 &20\nTransform:\n  m_GameObject: {fileID: 10}\n  m_Father: {fileID: 20}\n--- !u!4 &40\nTransform:\n  m_GameObject: {fileID: 90}\n--- !u!1001 &50\nPrefabInstance:\n  m_SourcePrefab: {fileID: 10, guid: abc123, type: 3}\n");
    let roots = s.roots().unwrap();
    assert_eq!(roots.len(), 3);
    assert!(roots[0].value_preview.contains('⚠'));
    assert_eq!(children(&s, &roots[0]).len(), 1);
    assert!(roots[1].value_preview.contains('⚠'));
    assert_eq!(&*roots[2].symbol.name, "PrefabInstance");
    assert!(children(&s, &roots[2]).is_empty());
    let mut at = roots[2].symbol.selection.start();
    at.line.0 += 2;
    at.column.0 = 27;
    assert!(s.unity_definition(at).is_none());
}

#[test]
fn deep_scene_builds_only_root_rows_and_one_level_on_demand() {
    use std::fmt::Write;
    let mut src = String::new();
    for i in (1..=3000).rev() {
        writeln!(src,"--- !u!1 &{}\nGameObject:\n  m_Name: Node{i}\n--- !u!4 &{}\nTransform:\n  m_GameObject: {{fileID: {}}}\n  m_Father: {{fileID: {}}}",2*i-1,2*i,2*i-1,2*i-2).unwrap();
    }
    let baseline = std::time::Instant::now();
    let yaml = ParsedStructure::parse(
        rove_docview::structure::StructuredLanguage::Yaml,
        Version(1),
        src.as_str().into(),
        5000,
        &Cancellation::default(),
    )
    .unwrap();
    let plain = baseline.elapsed();
    eprintln!(
        "generic YAML roots {} in {plain:?}",
        yaml.roots().unwrap().len()
    );
    drop(yaml);
    let start = std::time::Instant::now();
    let s = scene(&src);
    let roots = s.roots().unwrap();
    let elapsed = start.elapsed();
    assert_eq!(roots.len(), 1);
    assert_eq!(&*roots[0].symbol.name, "Node1");
    let kids = children(&s, &roots[0]);
    assert_eq!(kids.len(), 2);
    assert_eq!(&*kids[0].symbol.name, "Node2");
    assert!(kids[0].children.is_none());
    eprintln!(
        "6000 objects, {} bytes: roots {elapsed:?}, children {:?}",
        src.len(),
        start.elapsed() - elapsed
    );
}
