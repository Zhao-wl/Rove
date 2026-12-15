use rove_base::{Cancellation, Error, Utf8Column};
use rove_lang_cs::{
    relations::{check_usage_table, Usage, UsageRecord},
    Occurrence, Role,
};

#[test]
fn only_exact_calls_form_edges_and_keep_the_source_span() {
    let mut site = Occurrence {
        file: 5,
        line: 7,
        col: Utf8Column(12),
        symbol: 1,
        len: 3,
        role: Role::REF,
    };
    let call = UsageRecord::decode([0, 0, 0, 0, 4, 0, 0, 0]).unwrap();
    let (caller, target) = call.bind(&site, 2).unwrap().call().unwrap();
    assert_eq!((caller, target.symbol), (0, 1));
    assert_eq!(
        (target.file, target.line, target.col.0, target.len),
        (5, 7, 12, 3)
    );
    assert!(call.bind(&site, 1).is_none());
    assert!(UsageRecord::new(Some(2), Usage::Invocation)
        .unwrap()
        .bind(&site, 2)
        .is_none());
    for kind in [Usage::MethodGroup, Usage::Invocation, Usage::Unknown] {
        assert!(UsageRecord::new(None, kind)
            .unwrap()
            .bind(&site, 2)
            .unwrap()
            .call()
            .is_none());
    }
    for role in [Role::REF | Role::CANDIDATE, Role::DEF] {
        site.role = role;
        assert!(call.bind(&site, 2).is_none());
        let unknown = UsageRecord::new(None, Usage::Unknown).unwrap();
        assert!(unknown.bind(&site, 2).unwrap().call().is_none());
    }
}

#[test]
fn read_write_is_one_record_with_two_filter_matches() {
    let row = UsageRecord::decode([255, 255, 255, 255, 3, 0, 0, 0]).unwrap();
    assert_eq!(row, UsageRecord::new(None, Usage::ReadWrite).unwrap());
    assert!(Usage::ReadWrite.reads() && Usage::ReadWrite.writes());
    assert!(!Usage::Write.reads() && !Usage::Read.writes());
    assert!(UsageRecord::new(Some(u32::MAX), Usage::Invocation).is_none());
    assert!(UsageRecord::decode([1, 0, 0, 0, 5, 0, 0, 0]).is_none());
    assert!(UsageRecord::decode([255, 255, 255, 255, 7, 0, 0, 0]).is_none());
}

#[test]
fn unavailable_and_cancelled_are_distinct_from_empty() {
    let cancel = Cancellation::default();
    check_usage_table(4, 0, 0, &cancel).unwrap();
    for (format, rows) in [(3, 0), (4, 1), (5, 0)] {
        assert!(matches!(
            check_usage_table(format, 0, rows, &cancel),
            Err(Error::NotReady)
        ));
    }
    cancel.cancel();
    assert!(matches!(
        check_usage_table(3, 0, 0, &cancel),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        check_usage_table(4, 0, 0, &cancel),
        Err(Error::Cancelled)
    ));
}

#[test]
fn base_and_interface_edges_point_up_and_exclude_member_relations() {
    use rove_lang_cs::index::{
        Relation, REL_BASE_TYPE, REL_DECLARED_TYPE, REL_IMPLEMENTS, REL_OVERRIDES,
    };
    use rove_lang_cs::relations::TypeEdge;
    let mut row = Relation {
        from: 2,
        to: 1,
        kind: REL_BASE_TYPE,
    };
    assert_eq!(
        TypeEdge::from_relation(&row),
        Some(TypeEdge {
            derived: 2,
            base: 1
        })
    );
    for kind in [REL_IMPLEMENTS, REL_DECLARED_TYPE, REL_OVERRIDES, 99] {
        row.kind = kind;
        assert_eq!(TypeEdge::from_relation(&row), None);
    }
}
