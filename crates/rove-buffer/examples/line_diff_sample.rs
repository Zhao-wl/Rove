//! Fixed release sample for #432. Compare process peaks with/without --baseline.
use rove_base::Cancellation;
use rove_buffer::diff::{compare, Comparison};
use std::{fmt::Write, hint::black_box, time::Instant};

fn main() {
    let mut left = String::new();
    for i in 0..500_000 {
        writeln!(left, "public const int Item{i:06} = {i:06}; // 固定样本\r").unwrap();
    }
    let mut right = left.clone();
    for i in [12345, 120000, 250000, 360000, 490000] {
        let old = format!("Item{i:06}");
        let offset = right.find(&old).unwrap();
        right.replace_range(offset..offset + 4, "Edit");
    }
    println!("bytes/side={} lines/side=500000", left.len());
    let c = Cancellation::default();
    let baseline = std::env::args().any(|s| s == "--baseline");
    let mut ms = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        if baseline {
            black_box((&left, &right));
        } else {
            let Comparison::Text(diff) = compare(left.as_bytes(), right.as_bytes(), &c).unwrap()
            else {
                panic!("expected text")
            };
            assert!(!diff.coarse);
            assert_eq!(diff.changes.len(), 5);
            black_box(diff);
        }
        ms.push(start.elapsed().as_secs_f64() * 1000.);
    }
    ms.sort_by(f64::total_cmp);
    println!(
        "baseline={baseline} median_ms={:.3} max_ms={:.3}",
        ms[5], ms[10]
    );
}
