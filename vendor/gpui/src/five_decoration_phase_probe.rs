//! Isolated M4 diagnostic. The cycle counter is kept independent of the wall-clock budget.

use std::time::{Duration, Instant};
use windows::Win32::System::{
    Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime,
};

/// Per-window scope of the isolated five-decoration timing probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FiveDecorationPhaseMode {
    /// No extra timestamps or cycle-counter calls.
    #[default]
    Off,
    /// Capture only the two CodeView gap endpoints.
    Gap,
    /// Also mark the actual boundaries in GPUI root rendering.
    Roots,
}

/// A simultaneous monotonic wall time and Windows current-thread cycle observation.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationPhaseStamp {
    wall: Instant,
    cycles: Option<u64>,
}

impl FiveDecorationPhaseStamp {
    pub(crate) fn capture(wall: Instant) -> Self {
        let mut cycles = 0;
        // The current-thread pseudo-handle stays valid for this call and is not owned.
        let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles).is_ok() };
        Self {
            wall,
            cycles: ok.then_some(cycles),
        }
    }

    pub(crate) fn since(self, start: Self) -> Option<FiveDecorationPhaseDelta> {
        Some(FiveDecorationPhaseDelta {
            wall: self.wall.checked_duration_since(start.wall)?,
            cycles: self
                .cycles
                .zip(start.cycles)
                .and_then(|(end, start)| end.checked_sub(start)),
        })
    }
}

/// Two observations on the same UI thread, reported in their original units.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationPhaseDelta {
    /// Monotonic wall time between the two boundaries.
    pub wall: Duration,
    /// Thread-cycle delta. None means one sampled counter was unavailable or regressed.
    pub cycles: Option<u64>,
}

/// Gap attribution for one CodeView paint.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationGapTrace {
    /// Complete CodeView prepaint-return to CodeView paint-entry gap.
    pub total: Option<FiveDecorationPhaseDelta>,
    /// End of the CodeView prepaint to end of the entire root prepaint.
    pub remaining_root_prepaint: Option<FiveDecorationPhaseDelta>,
    /// End of root prepaint to completion of deferred prepaint.
    pub deferred_prepaint: Option<FiveDecorationPhaseDelta>,
    /// Deferred prepaint to completion of tooltip/prompt/drag prepaint and mouse hit testing.
    pub overlays_and_hit_test: Option<FiveDecorationPhaseDelta>,
    /// End of hit testing to CodeView paint. Includes the preceding root siblings.
    pub root_paint_before_code: Option<FiveDecorationPhaseDelta>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FiveDecorationRootStamps {
    pub(crate) root_prepaint_end: Option<FiveDecorationPhaseStamp>,
    pub(crate) deferred_prepaint_end: Option<FiveDecorationPhaseStamp>,
    pub(crate) hit_test_end: Option<FiveDecorationPhaseStamp>,
}

impl FiveDecorationRootStamps {
    pub(crate) fn gap(
        self,
        code_prepaint: FiveDecorationPhaseStamp,
        code_paint: FiveDecorationPhaseStamp,
    ) -> FiveDecorationGapTrace {
        FiveDecorationGapTrace {
            total: code_paint.since(code_prepaint),
            remaining_root_prepaint: self
                .root_prepaint_end
                .and_then(|root| root.since(code_prepaint)),
            deferred_prepaint: self
                .deferred_prepaint_end
                .zip(self.root_prepaint_end)
                .and_then(|(end, start)| end.since(start)),
            overlays_and_hit_test: self
                .hit_test_end
                .zip(self.deferred_prepaint_end)
                .and_then(|(end, start)| end.since(start)),
            root_paint_before_code: self
                .hit_test_end
                .and_then(|hit_test| code_paint.since(hit_test)),
        }
    }
}
