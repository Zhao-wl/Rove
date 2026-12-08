from pathlib import Path
import sys

file = Path(sys.argv[1])
source = file.read_text(encoding='utf-8')
old = """    let Some(plan) = plan(text.as_bytes(), &layout, workers * PARTS_PER_WORKER) else {
        return Ok(None);
    };"""
new = """    static DIAGNOSTIC: std::sync::OnceLock<(usize, bool)> = std::sync::OnceLock::new();
    let &(parts_per_worker, trace) = DIAGNOSTIC.get_or_init(|| {
        let parts = std::env::var("ROVE_PARTS_PER_WORKER_BENCH")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&value| matches!(value, 2 | 4 | 8 | 12))
            .unwrap_or(PARTS_PER_WORKER);
        (parts, std::env::var_os("ROVE_TRACE_CSHARP_PLAN").is_some())
    });
    let Some(plan) = plan(text.as_bytes(), &layout, workers * parts_per_worker) else {
        return Ok(None);
    };
    if trace {
        eprintln!(
            "ROVE_PLAN workers={} request={} actual={} repeated_bytes={}",
            workers, workers * parts_per_worker, plan.chunks.len(),
            (plan.header_end + source.len() - plan.footer_start) * (plan.chunks.len() - 1),
        );
    }"""
assert source.count(old) == 1
file.write_text(source.replace(old, new), encoding="utf-8", newline="\n")

