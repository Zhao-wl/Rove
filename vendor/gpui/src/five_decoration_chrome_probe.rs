//! Five fixed, disjoint paint regions for the isolated Rove M4 replay.
use crate::{
    Window,
    five_decoration_phase_probe::{FiveDecorationPhaseDelta, FiveDecorationPhaseStamp},
};
use std::time::{Duration, Instant};

/// A label attached to one existing Workbench Div.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FiveDecorationChromeRegion {
    /// Custom window title, including native window control registrations.
    TitleBar,
    /// Left activity bar.
    ActivityBar,
    /// Active sidebar and its existing child view.
    Sidebar,
    /// Editor group's tab header and controls.
    TabHeader,
    /// Editor group's breadcrumb row.
    Breadcrumbs,
    /// Existing wrapper of the Explorer's visible list.
    ExplorerList,
    /// Existing Outline content, including a real empty or loading message.
    OutlineBody,
    /// Outline's real hint (empty, loading, unsupported or too large).
    OutlineHint,
}

impl FiveDecorationChromeRegion {
    fn sidebar_child(self) -> Option<usize> {
        match self {
            Self::ExplorerList => Some(0),
            Self::OutlineBody | Self::OutlineHint => Some(1),
            _ => None,
        }
    }
}

const REGIONS: usize = 5;
const SIDEBAR_CHILDREN: usize = 2;
const COUNTERS: usize = 7;
type Counts = [usize; COUNTERS];

/// Duration, cycles, and work counts added by one marked Div's actual paint.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationChromeSample {
    /// Wall time and original UI thread cycle delta.
    pub timing: FiveDecorationPhaseDelta,
    /// Mouse listeners, accessed-state entries, scene ops, quads, mono sprites,
    /// poly sprites and window control hitboxes, in that order.
    pub work: [usize; COUNTERS],
}

/// Counts along the existing redraw and AnyView cache paths of one measurement frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FiveDecorationScrollDraw {
    /// Serial number of actual draws in the window during this measurement.
    pub sequence: usize,
    /// Window::draw entered with Window::refresh's refresh flag already set.
    pub refreshing_at_draw_start: bool,
    /// AnyView prepaint entered the opt-in cache path.
    pub anyview_cache_attempts: usize,
    /// Cache attempts made while refreshing, including refresh inherited from a caching parent.
    pub anyview_cache_attempts_while_refreshing: usize,
    /// AnyView cache prepaint ranges actually reused.
    pub anyview_prepaint_reuses: usize,
    /// AnyView cached paint ranges actually reused before CodeView.
    pub anyview_paint_reuses_before_code: usize,
}

/// Counts for all actual Window::draw calls while measuring the fixed scroll trajectory.
#[derive(Clone, Copy, Debug, Default)]
pub struct FiveDecorationScrollDrawTotals {
    /// The number of actual draws, including any without a CodeView record.
    pub draws: usize,
    /// Actual draws that entered with the refresh flag set.
    pub draws_refreshing: usize,
    /// Actual draws that entered without the refresh flag set.
    pub draws_not_refreshing: usize,
}

/// Region observations joined to the original CodeView paint-end timestamp.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationChromeFrame {
    /// Original FrameStats end of CodeView paint.
    pub end: Instant,
    /// Title, activity, sidebar, tab header and breadcrumbs, in that order.
    pub regions: [Option<FiveDecorationChromeSample>; REGIONS],
    /// The scopes overlapped, repeated or produced an invalid interval or count.
    pub invalid_scope: bool,
    /// Existing redraw and AnyView cache observations before the CodeView paint.
    pub scroll: FiveDecorationScrollDraw,
    /// Two disjoint child measurements inside the original Sidebar region.
    pub sidebar_children: [Option<FiveDecorationChromeSample>; SIDEBAR_CHILDREN],
    /// A child was nested, repeated, outside Sidebar, or invalid.
    pub invalid_sidebar_scope: bool,
}

/// The ListView entity that constructed row elements in this draw.
#[derive(Clone, Copy, Debug)]
pub enum FiveDecorationListKind {
    /// Explorer's visible file list.
    Explorer,
    /// Workbench's Outline list, excluding symbol quick-pick.
    Outline,
}

/// One measured list-row construction scope, carried only within a draw.
pub struct FiveDecorationRowsMark {
    sequence: usize,
    bucket: usize,
    start: FiveDecorationPhaseStamp,
}

/// Aggregated work for one list and either ordinary or sticky rows.
#[derive(Clone, Copy, Debug, Default)]
pub struct FiveDecorationRowsBuild {
    /// Number of entered construction scopes, including empty row sets.
    pub calls: usize,
    /// Number of row elements constructed across those scopes.
    pub rows: usize,
    /// Sum of monotonic construction durations.
    pub wall: Duration,
    /// Sum of thread cycles, absent if any contributing counter was missing.
    pub cycles: Option<u64>,
}

/// Independent diagnostic record for a complete actual Window::draw.
#[derive(Clone, Copy, Debug)]
pub struct FiveDecorationDrawWork {
    /// The same monotonic draw sequence used by the CodeView chrome probe.
    pub sequence: usize,
    /// Window::draw entry through its final state update before return.
    pub draw: Option<FiveDecorationPhaseDelta>,
    /// Whether the original draw entered with GPUI's refresh flag set.
    pub refreshing: bool,
    /// Actual painted Outline body variant; None means not observed.
    pub outline_body: Option<&'static str>,
    /// Explorer visible/sticky then Outline visible/sticky.
    pub lists: [FiveDecorationRowsBuild; 4],
    /// A row mark crossed a draw boundary or produced an invalid duration.
    pub invalid_rows: bool,
}

pub(crate) struct ChromePaintMark {
    region: FiveDecorationChromeRegion,
    stamp: FiveDecorationPhaseStamp,
    work: Counts,
}

pub(crate) struct ChromePaintProbe {
    before_code: bool,
    sealed: bool,
    active_region: Option<FiveDecorationChromeRegion>,
    invalid_scope: bool,
    regions: [Option<FiveDecorationChromeSample>; REGIONS],
    measure_sidebar: bool,
    active_sidebar_child: bool,
    invalid_sidebar_scope: bool,
    sidebar_children: [Option<FiveDecorationChromeSample>; SIDEBAR_CHILDREN],
    frames: Vec<FiveDecorationChromeFrame>,
    scroll: FiveDecorationScrollDraw,
    draw_totals: FiveDecorationScrollDrawTotals,
    measure_draw_work: bool,
    draw_start: Option<FiveDecorationPhaseStamp>,
    outline_body: Option<&'static str>,
    rows_build: [FiveDecorationRowsBuild; 4],
    invalid_rows: bool,
    draw_work: Vec<FiveDecorationDrawWork>,
}

impl ChromePaintProbe {
    fn new(measure_sidebar: bool, measure_draw_work: bool) -> Self {
        Self {
            before_code: false,
            sealed: false,
            active_region: None,
            invalid_scope: false,
            regions: [None; REGIONS],
            measure_sidebar,
            active_sidebar_child: false,
            invalid_sidebar_scope: false,
            sidebar_children: [None; SIDEBAR_CHILDREN],
            frames: Vec::with_capacity(256),
            scroll: FiveDecorationScrollDraw::default(),
            draw_totals: FiveDecorationScrollDrawTotals::default(),
            measure_draw_work,
            draw_start: None,
            outline_body: None,
            rows_build: [FiveDecorationRowsBuild::default(); 4],
            invalid_rows: false,
            draw_work: if measure_draw_work { Vec::with_capacity(256) } else { Vec::new() },
        }
    }

    fn begin_frame(&mut self) {
        self.before_code = true;
        self.sealed = false;
        self.active_region = None;
        self.invalid_scope = false;
        self.regions.fill(None);
        self.active_sidebar_child = false;
        self.invalid_sidebar_scope = false;
        self.sidebar_children.fill(None);
    }
}

impl Window {
    /// Turn on fixed-region sampling for the measured interval of the native test.
    pub fn start_five_decoration_chrome_probe(&mut self, measure_sidebar: bool, measure_draw_work: bool) {
        self.five_decoration_chrome = Some(Box::new(ChromePaintProbe::new(measure_sidebar, measure_draw_work)));
    }

    pub(crate) fn begin_five_decoration_draw_work(&mut self) {
        let Some(probe) = &mut self.five_decoration_chrome else { return };
        if probe.measure_draw_work {
            probe.draw_start = Some(FiveDecorationPhaseStamp::capture(Instant::now()));
            probe.rows_build.fill(FiveDecorationRowsBuild::default());
            probe.outline_body = None;
            probe.invalid_rows = false;
        }
    }

    pub(crate) fn finish_five_decoration_draw_work(&mut self) {
        let Some(probe) = &mut self.five_decoration_chrome else { return };
        let Some(start) = probe.draw_start.take() else { return };
        let draw = FiveDecorationPhaseStamp::capture(Instant::now()).since(start);
        probe.draw_work.push(FiveDecorationDrawWork {
            sequence: probe.scroll.sequence,
            draw,
            refreshing: probe.scroll.refreshing_at_draw_start,
            outline_body: probe.outline_body,
            lists: probe.rows_build,
            invalid_rows: probe.invalid_rows,
        });
    }

    /// Start timing row construction within the current measured draw.
    pub fn begin_five_decoration_rows(&self, kind: FiveDecorationListKind, sticky: bool) -> Option<FiveDecorationRowsMark> {
        let probe = self.five_decoration_chrome.as_ref()?;
        probe.draw_start?;
        Some(FiveDecorationRowsMark {
            sequence: probe.scroll.sequence,
            bucket: (kind as usize) * 2 + usize::from(sticky),
            start: FiveDecorationPhaseStamp::capture(Instant::now()),
        })
    }

    /// Finish the row scope before the generated list enters layout or paint.
    pub fn finish_five_decoration_rows(&mut self, mark: FiveDecorationRowsMark, rows: usize) {
        let end = FiveDecorationPhaseStamp::capture(Instant::now());
        let Some(probe) = &mut self.five_decoration_chrome else { return };
        let Some(delta) = end.since(mark.start) else { probe.invalid_rows = true; return };
        if probe.draw_start.is_none() || probe.scroll.sequence != mark.sequence {
            probe.invalid_rows = true;
            return;
        }
        let cell = &mut probe.rows_build[mark.bucket];
        cell.cycles = if cell.calls == 0 {
            delta.cycles
        } else {
            cell.cycles.zip(delta.cycles).and_then(|(a, b)| a.checked_add(b))
        };
        cell.calls += 1;
        cell.rows += rows;
        cell.wall += delta.wall;
    }

    pub(crate) fn begin_five_decoration_scroll_draw(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            let refreshing = self.refreshing;
            probe.draw_totals.draws += 1;
            probe.draw_totals.draws_refreshing += usize::from(refreshing);
            probe.draw_totals.draws_not_refreshing += usize::from(!refreshing);
            probe.scroll = FiveDecorationScrollDraw {
                sequence: probe.draw_totals.draws,
                refreshing_at_draw_start: refreshing,
                ..Default::default()
            };
        }
    }

    pub(crate) fn note_five_decoration_anyview_cache_attempt(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            probe.scroll.anyview_cache_attempts += 1;
            probe.scroll.anyview_cache_attempts_while_refreshing += usize::from(self.refreshing);
        }
    }

    pub(crate) fn note_five_decoration_anyview_prepaint_reuse(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            probe.scroll.anyview_prepaint_reuses += 1;
        }
    }

    pub(crate) fn note_five_decoration_anyview_paint_reuse(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            if probe.before_code {
                probe.scroll.anyview_paint_reuses_before_code += 1;
            }
        }
    }

    pub(crate) fn begin_five_decoration_chrome_prefix(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            probe.begin_frame();
        }
    }

    pub(crate) fn begin_five_decoration_chrome_region(
        &mut self,
        region: FiveDecorationChromeRegion,
    ) -> Option<ChromePaintMark> {
        let probe = self.five_decoration_chrome.as_mut()?;
        if !probe.before_code {
            return None;
        }
        if probe.draw_start.is_some() && matches!(region, FiveDecorationChromeRegion::OutlineBody | FiveDecorationChromeRegion::OutlineHint) {
            let body = if region == FiveDecorationChromeRegion::OutlineHint { "hint" } else { "list" };
            let duplicate = probe.outline_body.replace(body).is_some();
            probe.invalid_rows |= duplicate || probe.active_region != Some(FiveDecorationChromeRegion::Sidebar);
        }
        if let Some(child) = region.sidebar_child() {
            if !probe.measure_sidebar {
                return None;
            }
            if probe.active_region != Some(FiveDecorationChromeRegion::Sidebar)
                || probe.active_sidebar_child
                || probe.sidebar_children[child].is_some()
            {
                probe.invalid_sidebar_scope = true;
                return None;
            }
            probe.active_sidebar_child = true;
        } else {
            if probe.active_region.is_some() || probe.regions[region as usize].is_some() {
                probe.invalid_scope = true;
                return None;
            }
            probe.active_region = Some(region);
        }
        let work = self.five_decoration_chrome_counts();
        Some(ChromePaintMark {
            region,
            stamp: FiveDecorationPhaseStamp::capture(Instant::now()),
            work,
        })
    }

    pub(crate) fn end_five_decoration_chrome_region(&mut self, mark: ChromePaintMark) {
        let stamp = FiveDecorationPhaseStamp::capture(Instant::now());
        let work = self.five_decoration_chrome_counts();
        let Some(probe) = self.five_decoration_chrome.as_mut() else {
            return;
        };
        let child = mark.region.sidebar_child();
        let invalid = if child.is_some() {
            probe.active_sidebar_child = false;
            &mut probe.invalid_sidebar_scope
        } else {
            probe.active_region = None;
            &mut probe.invalid_scope
        };
        let Some(timing) = stamp.since(mark.stamp) else {
            *invalid = true;
            return;
        };
        let mut delta = [0; COUNTERS];
        for ((added, after), before) in delta.iter_mut().zip(work).zip(mark.work) {
            let Some(diff) = after.checked_sub(before) else {
                *invalid = true;
                return;
            };
            *added = diff;
        }
        if !probe.before_code {
            *invalid = true;
            return;
        }
        let sample = Some(FiveDecorationChromeSample {
            timing,
            work: delta,
        });
        if let Some(child) = child {
            probe.sidebar_children[child] = sample;
        } else {
            probe.regions[mark.region as usize] = sample;
        }
    }

    /// Close the region scope before any CodeView paint or input registration.
    pub fn seal_five_decoration_chrome_prefix(&mut self) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            if probe.before_code {
                probe.before_code = false;
                probe.sealed = true;
                probe.invalid_scope |= probe.active_region.is_some();
                probe.invalid_sidebar_scope |= probe.active_sidebar_child;
            }
        }
    }

    /// Record the sealed prefix after the original CodeView frame timer stopped.
    pub fn record_five_decoration_chrome_frame(&mut self, end: Instant) {
        if let Some(probe) = &mut self.five_decoration_chrome {
            if probe.sealed {
                probe.sealed = false;
                probe.frames.push(FiveDecorationChromeFrame {
                    end,
                    regions: probe.regions,
                    invalid_scope: probe.invalid_scope,
                    scroll: probe.scroll,
                    sidebar_children: probe.sidebar_children,
                    invalid_sidebar_scope: probe.invalid_sidebar_scope,
                });
            }
        }
    }

    /// Drain the raw isolated observations for reporting after replay.
    pub fn take_five_decoration_chrome_frames(
        &mut self,
    ) -> (
        Vec<FiveDecorationChromeFrame>,
        FiveDecorationScrollDrawTotals,
        Vec<FiveDecorationDrawWork>,
    ) {
        self.five_decoration_chrome
            .take()
            .map_or_else(Default::default, |probe| (probe.frames, probe.draw_totals, probe.draw_work))
    }
}
