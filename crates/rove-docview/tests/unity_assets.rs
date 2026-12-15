use rove_base::{Cancellation, Error};
use rove_docview::unity::{Asset, Resolution};
use std::path::Path;

fn parse(s: &str) -> Asset {
    Asset::parse(
        Path::new("A.prefab"),
        s.as_bytes(),
        &Cancellation::default(),
    )
    .unwrap()
    .unwrap()
}

#[test]
fn object_ranges_and_references_round_trip_in_original_utf8() {
    let source = concat!(
        "\u{feff}%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n",
        "--- !u!1 &-42\nGameObject:\n  m_Name: \"主\\u89d2\"\n",
        "  m_Component:\n  - component: {fileID: 1234567890123456789}\n",
        "  m_Nested:\n    m_Name: ignored\n  note: '{fileID: 2}' # {fileID: 3}\n",
        "--- !u!114 &1234567890123456789 stripped\nMonoBehaviour:\n",
        "  m_GameObject: {fileID: -42}\n  m_Script: {guid: 1234abcd, fileID: -42, type: 3}\n",
        "  m_Other: {fileID: 0}\n  m_Missing:\n    fileID: 999\n",
        "  m_Children:\n  - {fileID: -42}\n",
    )
    .replace('\n', "\r\n");
    for ext in ["prefab", "unity", "ASSET"] {
        let path = format!("Assets/A.{ext}");
        let a = Asset::parse(
            Path::new(&path),
            source.as_bytes(),
            &Cancellation::default(),
        )
        .unwrap()
        .unwrap();
        assert!(a.invalid.is_empty(), "{a:?}");
        assert_eq!(a.objects().len(), 2);
        let go = &a.objects()[0];
        let script = &a.objects()[1];
        assert_eq!(go.class_id, 1);
        assert_eq!(go.name.as_deref(), Some("主角"));
        assert_eq!(go.kind, "GameObject");
        assert_eq!(&source[go.id_range.clone()], "-42");
        assert_eq!(go.range.end, script.range.start);
        assert!(source[script.range.clone()].starts_with("--- !u!114"));
        assert_eq!(script.range.end, source.len());
        assert!(script.stripped);
        assert_eq!(go.references.len(), 1);
        assert_eq!(go.references[0].field.as_deref(), Some("component"));
        assert_eq!(a.resolve(&go.references[0]), Resolution::Object(1));
        assert_eq!(
            script
                .references
                .iter()
                .map(|r| a.resolve(r))
                .collect::<Vec<_>>(),
            [
                Resolution::Object(0),
                Resolution::External,
                Resolution::Null,
                Resolution::Missing,
                Resolution::Object(0)
            ]
        );
        assert_eq!(script.references[1].field.as_deref(), Some("m_Script"));
        assert_eq!(script.references[4].field.as_deref(), Some("m_Children"));
        for r in go.references.iter().chain(&script.references) {
            assert_eq!(&source[r.id_range.clone()], r.file_id.to_string());
        }
    }
}

#[test]
fn duplicate_and_truncated_documents_never_redirect_to_a_neighbour() {
    let s = concat!(
        "--- !u!99877 &1\nCustom:\n  m_Name: 'A''B'\n  parent: {fileID: 2}\n",
        "--- !u!4 &2\nTransform:\n  m_GameObject: {fileID: 1}\n",
        "--- !u!4 &2\nTransform:\n  m_GameObject: {fileID: 1}\n",
        "--- !u!4 &broken\nTransform:\n  x: 7\n",
        "--- !u!4 &3\nTransform:\n  x: {fileID:",
    );
    let a = parse(s);
    assert_eq!(a.objects().len(), 3, "{a:?}");
    assert_eq!(a.invalid.len(), 2);
    assert_eq!(a.objects()[0].name.as_deref(), Some("A'B"));
    assert_eq!(a.objects()[0].class_id, 99877);
    assert_eq!(
        a.resolve(&a.objects()[0].references[0]),
        Resolution::Duplicate
    );
    assert_eq!(
        a.resolve(&a.objects()[1].references[0]),
        Resolution::Object(0)
    );
}

#[test]
fn unrelated_yaml_binary_and_cancelled_work_do_not_produce_objects() {
    let path = Path::new("x.asset");
    let c = Cancellation::default();
    for b in [
        b"ordinary: yaml\n".as_slice(),
        b"--- !u!1 &1\n\0",
        b"--- !u!1 &1\n\xff",
    ] {
        assert!(Asset::parse(path, b, &c).unwrap().is_none());
    }
    assert!(Asset::parse(Path::new("a.yaml"), b"--- !u!1 &1\nA: {}", &c)
        .unwrap()
        .is_none());
    c.cancel();
    assert!(matches!(
        Asset::parse(path, b"--- !u!1 &1\nA: {}", &c),
        Err(Error::Cancelled)
    ));
}

#[test]
fn malformed_root_and_duplicate_keys_are_isolated_at_document_boundaries() {
    let a = parse(concat!(
        "---   !u!1 &1 # comment\nGameObject:\n  m_Name: Root\n",
        "--- !u!4 &2\n- Transform:\n    m_GameObject: {fileID: 1}\n",
        "--- !u!4 &3\nTransform:\n  parent: {fileID: 1, fileID: 2}\n",
        "--- !u!4 &4\nTransform:\n  parent: {fileID: 1, guid: a, guid: b}\n",
        "--- !u!4 &5\nTransform:\n  m_GameObject: {fileID: 1}\n"
    ));
    assert_eq!(a.invalid.len(), 3, "{a:?}");
    assert_eq!(a.objects().len(), 2);
    assert_eq!(
        a.resolve(&a.objects()[1].references[0]),
        Resolution::Object(0)
    );
}
