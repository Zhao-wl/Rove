"""Time the production C# partition pipeline without changing its result."""
from pathlib import Path
import sys

path = Path(sys.argv[1])
source = path.read_text(encoding="utf-8")


def replace(old, new):
    global source
    if source.count(old) != 1:
        raise ValueError(f"Unexpected source around {old[:100]!r}")
    source = source.replace(old, new, 1)


replace(
    "fn parse_parts(\n",
    """#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn GetCurrentThreadId() -> u32;
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
    fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
}

#[cfg(windows)]
fn part_thread_cycles() -> u64 {
    let mut cycles = 0;
    // Query the current thread's pseudohandle. No owned handle is opened.
    assert_ne!(unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) }, 0);
    cycles
}

#[cfg(not(windows))]
fn part_thread_cycles() -> u64 {
    0
}

#[cfg(windows)]
fn part_thread_id() -> u32 {
    unsafe { GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn part_thread_id() -> u32 {
    0
}

#[cfg(windows)]
fn partition_qpc() -> i64 {
    let mut value = 0;
    assert_ne!(unsafe { QueryPerformanceCounter(&mut value) }, 0);
    value
}

#[cfg(not(windows))]
fn partition_qpc() -> i64 {
    0
}

#[cfg(windows)]
fn partition_qpc_frequency() -> i64 {
    let mut frequency = 0;
    assert_ne!(unsafe { QueryPerformanceFrequency(&mut frequency) }, 0);
    frequency
}

#[cfg(not(windows))]
fn partition_qpc_frequency() -> i64 {
    0
}

struct PartTiming {
    thread: u32,
    at: [std::time::Instant; 5],
    cycles: [u64; 5],
    parse_qpc: [i64; 2],
}

impl PartTiming {
    fn start() -> Self {
        let thread = part_thread_id();
        let cycles = part_thread_cycles();
        let parse_start = partition_qpc();
        Self {
            thread,
            at: [std::time::Instant::now(); 5],
            cycles: [cycles; 5],
            parse_qpc: [parse_start, 0],
        }
    }

    fn mark(&mut self, stage: usize) {
        if stage == 1 {
            self.parse_qpc[1] = partition_qpc();
        }
        self.at[stage] = std::time::Instant::now();
        self.cycles[stage] = part_thread_cycles();
    }
}

fn parse_parts(
""",
)

replace(
    "    let text = source.contiguous();\n    let Some(layout) = scan(text.as_bytes(), work)? else {",
    """    static MEASURE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let measured = *MEASURE.get_or_init(|| std::env::var_os("ROVE_CSHARP_PART_TRACE").is_some())
        && wanted.is_some();
    let started = measured.then(std::time::Instant::now);
    let text = source.contiguous();
    let Some(layout) = scan(text.as_bytes(), work)? else {""",
)

replace(
    """    let parsed = parallel_map(&plan.chunks, workers, |chunk| {
        let tree = Grammar::Csharp.parse_ranges(source, &chunk.included, None, work)?;
        if !is_independent(&tree, plan.header_end, plan.footer_start, container) {
            return Ok(None);
        }
        let mut captures = Vec::new();""",
    """    let queued = measured.then(std::time::Instant::now);
    let parsed = parallel_map(&plan.chunks, workers, |chunk| {
        let mut timing = measured.then(PartTiming::start);
        let tree = Grammar::Csharp.parse_ranges(source, &chunk.included, None, work)?;
        if let Some(timing) = &mut timing {
            timing.mark(1);
        }
        if !is_independent(&tree, plan.header_end, plan.footer_start, container) {
            return Ok(None);
        }
        if let Some(timing) = &mut timing {
            timing.mark(2);
        }
        let mut captures = Vec::new();""",
)

replace(
    """        let mut folds = Vec::new();
        if !super::folds::csharp_nodes(&tree, &fold_span, &mut folds, work, prune_single_line)? {""",
    """        if let Some(timing) = &mut timing {
            timing.mark(3);
        }
        let mut folds = Vec::new();
        if !super::folds::csharp_nodes(&tree, &fold_span, &mut folds, work, prune_single_line)? {""",
)

replace(
    """        Ok(Some((tree, captures, folds)))
    })?;
    let mut parts = Vec::with_capacity(parsed.len());
    let mut highlights = Vec::with_capacity(parsed.iter().flatten().map(|(_, c, _)| c.len()).sum());
    let mut folds = Vec::with_capacity(parsed.iter().flatten().map(|(_, _, f)| f.len()).sum());
    for (chunk, parsed) in plan.chunks.into_iter().zip(parsed) {
        let Some((tree, captures, part_folds)) = parsed else {
            return Ok(None);
        };""",
    """        if let Some(timing) = &mut timing {
            timing.mark(4);
        }
        Ok(Some((tree, captures, folds, timing)))
    })?;
    let joined = measured.then(std::time::Instant::now);
    let mut timings = measured.then(|| Vec::with_capacity(parsed.len()));
    let mut parts = Vec::with_capacity(parsed.len());
    let mut highlights = Vec::with_capacity(parsed.iter().flatten().map(|(_, c, _, _)| c.len()).sum());
    let mut folds = Vec::with_capacity(parsed.iter().flatten().map(|(_, _, f, _)| f.len()).sum());
    for (chunk, parsed) in plan.chunks.into_iter().zip(parsed) {
        let Some((tree, captures, part_folds, timing)) = parsed else {
            return Ok(None);
        };
        if let (Some(timings), Some(timing)) = (&mut timings, timing) {
            timings.push((chunk.span.clone(), captures.len(), part_folds.len(), timing));
        }""",
)

replace(
    """    Ok(Some((
        Parts {
            header_end: plan.header_end,""",
    """    if let (Some(started), Some(queued), Some(joined), Some(timings)) =
        (started, queued, joined, timings)
    {
        let assembled = std::time::Instant::now();
        let ns = |at: std::time::Instant| at.duration_since(started).as_nanos();
        // Nothing prints until all measured regions have finished.
        use std::fmt::Write;
        let mut output = String::new();
        writeln!(
            &mut output,
            "ROVE_PART_BATCH {} {} {} {} {} {} {}",
            len, workers, timings.len(), ns(queued), ns(joined), ns(assembled), partition_qpc_frequency()
        ).unwrap();
        for (span, captures, folds, timing) in timings {
            writeln!(
                &mut output,
                "ROVE_PART_STAGE {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
                span.start, span.end, timing.thread, ns(timing.at[0]), ns(timing.at[1]),
                ns(timing.at[2]), ns(timing.at[3]), ns(timing.at[4]),
                timing.cycles[1] - timing.cycles[0], timing.cycles[2] - timing.cycles[1],
                timing.cycles[3] - timing.cycles[2], timing.cycles[4] - timing.cycles[3],
                captures, folds, timing.parse_qpc[0], timing.parse_qpc[1]
            ).unwrap();
        }
        eprint!("{output}");
    }
    Ok(Some((
        Parts {
            header_end: plan.header_end,""",
)

path.write_text(source, encoding="utf-8", newline="\n")
