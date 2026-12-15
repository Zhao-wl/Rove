use rove_base::{Cancellation, Error};
use rove_buffer::diff::{compare, Comparison, Diff, Kind, MAX_BYTES, MAX_LINES};

fn diff(left: &str, right: &str) -> Diff {
    let Comparison::Text(diff) =
        compare(left.as_bytes(), right.as_bytes(), &Cancellation::default()).unwrap()
    else {
        panic!("expected text")
    };
    let mut end = 0;
    let mut restored = String::new();
    for change in &diff.changes {
        restored.push_str(&left[end..change.left.bytes.start]);
        assert_eq!(restored.len(), change.right.bytes.start);
        restored.push_str(&right[change.right.bytes.clone()]);
        end = change.left.bytes.end;
    }
    restored.push_str(&left[end..]);
    assert_eq!(restored, right);
    assert_eq!(diff.right_line(diff.left_lines), None);
    assert_eq!(diff.left_line(diff.right_lines), None);
    diff
}

#[test]
fn maps_unchanged_rows_past_all_three_edit_kinds() {
    let d = diff("A\nB\nC\nD\nE\nF\nG\n", "insert\nA\nB\n改\nD\nE\nG\n");
    assert_eq!(
        d.changes.iter().map(|c| c.kind()).collect::<Vec<_>>(),
        [Kind::Insert, Kind::Replace, Kind::Delete]
    );
    assert_eq!(d.right_line(0), Some(1));
    assert_eq!(d.left_line(0), None);
    assert_eq!(d.right_line(2), None);
    assert_eq!(d.left_line(3), None);
    assert_eq!(d.right_line(3), Some(4));
    assert_eq!(d.right_line(5), None);
    assert_eq!(d.left_line(6), Some(6));
}

#[test]
fn exact_bytes_include_unicode_and_line_terminators() {
    assert_eq!(diff("", "").left_lines, 0);
    assert_eq!(diff("", "\n").changes[0].kind(), Kind::Insert);
    assert_eq!(diff("尾", "").changes[0].kind(), Kind::Delete);
    assert_eq!(diff("尾\n", "尾").changes[0].left.bytes, 0..4);
    let d = diff("x\r\n🙂\r中\n", "x\n🙂\r中\n");
    assert_eq!(d.left_lines, 3);
    assert_eq!(d.changes[0].left.bytes, 0..3);
    let s = "x".repeat(65535) + "\r\n";
    assert_eq!(diff(&s, &s).left_lines, 1);
    let huge = "字".repeat(400_000);
    assert_eq!(diff(&huge, &(huge.clone() + "!")).left_lines, 1);
}

// Independent dynamic-programming oracle over every pair of two-letter words
// through length five. Includes ambiguous alignments of repeated lines.
#[test]
fn minimal_and_reversible_on_repeated_lines() {
    let cases: Vec<_> = (1..64u32)
        .map(|n| {
            (0..n.ilog2())
                .map(|i| if n & (1 << i) == 0 { "a\n" } else { "b\n" })
                .collect::<String>()
        })
        .collect();
    for a in &cases {
        for b in &cases {
            let d = diff(a, b);
            let mut distance = [[0; 6]; 6];
            for i in 0..=d.left_lines {
                for j in 0..=d.right_lines {
                    distance[i][j] = if i == 0 || j == 0 {
                        i + j
                    } else if a.as_bytes()[2 * i - 2] == b.as_bytes()[2 * j - 2] {
                        distance[i - 1][j - 1]
                    } else {
                        1 + distance[i - 1][j].min(distance[i][j - 1])
                    };
                }
            }
            assert!(!d.coarse);
            let edits = d
                .changes
                .iter()
                .map(|h| h.left.lines.len() + h.right.lines.len())
                .sum::<usize>();
            assert_eq!(
                edits, distance[d.left_lines][d.right_lines],
                "{a:?} -> {b:?}"
            );
            for i in 0..d.left_lines {
                if let Some(j) = d.right_line(i) {
                    assert_eq!(d.left_line(j), Some(i));
                    assert_eq!(a.as_bytes()[2 * i], b.as_bytes()[2 * j]);
                } else {
                    assert!(d.changes.iter().any(|h| h.left.lines.contains(&i)));
                }
            }
        }
    }
}

#[test]
fn bounded_fallback_preserves_common_context_and_never_reports_equality() {
    let a = format!("prefix\n{}suffix\n", "a\n".repeat(1100));
    let b = format!("prefix\n{}suffix\n", "b\n".repeat(1100));
    let d = diff(&a, &b);
    assert!(d.coarse);
    assert_eq!(d.changes.len(), 1);
    assert_eq!(d.changes[0].left.lines, 1..1101);
    assert_eq!(d.left_line(1101), Some(1101));
    let c = Cancellation::default();
    for data in [b"\0".as_slice(), b"\xff"] {
        assert_eq!(compare(b"", data, &c).unwrap(), Comparison::Binary);
    }
    assert_eq!(
        compare(&vec![b'\n'; MAX_LINES + 1], b"", &c).unwrap(),
        Comparison::TooLarge
    );
    assert_eq!(
        compare(b"", &vec![0; MAX_BYTES + 1], &c).unwrap(),
        Comparison::TooLarge
    );
    c.cancel();
    assert!(matches!(compare(b"", b"", &c), Err(Error::Cancelled)));
}
