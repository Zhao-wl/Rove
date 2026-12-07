//! M4 acceptance, run in the isolated archive with ordinary native Windows GPUI.
use super::*;
use crate::code_view::FrameStats;
use gpui::{
    FiveDecorationChromeFrame, FiveDecorationChromeSample, FiveDecorationDrawWork,
    FiveDecorationGapTrace, FiveDecorationPhaseDelta, FiveDecorationPhaseMode,
    FiveDecorationScrollDrawTotals,
};
use rove_buffer::TextSource;
use rove_lang_cs::{
    query::{CsQueries, Precision},
    router::ManualSemantic,
    CsIndex,
};
use serde_json::{json, Value as Json};
use std::{cell::RefCell, rc::Rc, time::Duration};

const LAYERS: [&str; 5] = ["minimap", "sticky", "brackets", "semantic", "overview"];
const SPAN: usize = 48;
const PERIOD: usize = SPAN * 2;
const WARMUP: usize = PERIOD * 2;
const SAMPLES: usize = PERIOD * 2;
const BUDGET: Duration = Duration::from_millis(1);

struct Inputs {
    root: PathBuf,
    resource: Resource,
    index: Arc<CsIndex>,
    anchor: u64,
    variant: String,
    off: Option<usize>,
    report: PathBuf,
    measure_sidebar: bool,
    measure_draw_work: bool,
}

impl Inputs {
    fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let get = |key| -> Result<String, Box<dyn std::error::Error>> { Ok(std::env::var(key)?) };
        let variant = get("ROVE_FIVE_VARIANT")?;
        let off = if variant == "all" {
            None
        } else {
            Some(
                LAYERS
                    .iter()
                    .position(|layer| *layer == variant)
                    .ok_or("unknown ROVE_FIVE_VARIANT")?,
            )
        };
        let measure_sidebar = match std::env::var("ROVE_FIVE_MEASURE_SIDEBAR").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("0") => false,
            Ok("1") => true,
            _ => return Err("ROVE_FIVE_MEASURE_SIDEBAR must be 0 or 1".into()),
        };
        let measure_draw_work = match std::env::var("ROVE_FIVE_MEASURE_DRAW_WORK").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("0") => false,
            Ok("1") => true,
            _ => return Err("ROVE_FIVE_MEASURE_DRAW_WORK must be 0 or 1".into()),
        };
        let file = get("ROVE_FIVE_FILE")?;
        Ok(Self {
            root: PathBuf::from(get("ROVE_FIVE_PROJECT")?),
            resource: Resource::Workspace(WorkspacePath::new(&file)?),
            index: Arc::new(CsIndex::open(get("ROVE_FIVE_INDEX")?)?),
            anchor: get("ROVE_FIVE_ANCHOR")?.parse()?,
            variant,
            off,
            report: PathBuf::from(get("ROVE_FIVE_REPORT")?),
            measure_sidebar,
            measure_draw_work,
        })
    }

    fn settings(&self) -> Json {
        json!({
            "editor.minimap.enabled": self.off != Some(0),
            "editor.minimap.autohide": "none",
            "editor.stickyScroll.enabled": self.off != Some(1),
            "editor.bracketPairColorization.enabled": self.off != Some(2),
            "editor.semanticHighlighting.enabled": self.off != Some(3),
            "editor.wordWrap": "off",
            "editor.smoothScrolling": false
        })
    }
}

pub fn run_five_decoration_probe() -> i32 {
    match run() {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            eprintln!("M4 five-decoration harness failed: {err}");
            2
        }
    }
}

fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let input = Rc::new(Inputs::from_env()?);
    let user = tempfile::tempdir()?;
    std::fs::write(
        user.path().join("settings.json"),
        serde_json::to_vec_pretty(&input.settings())?,
    )?;
    let mut options = rove_config::SettingsOptions::new(user.path(), user.path().join("backup"));
    options.watch = None;
    let settings = Arc::new(rove_config::SettingsService::open(
        options,
        crate::app_settings::registry()?,
    ));
    let output = Rc::new(RefCell::new(None));
    let report = output.clone();
    let run_input = input.clone();
    Application::new().run(move |cx| {
        let input = run_input;
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(crate::shell::icons::FONT)])
            .expect("workbench icon font");
        crate::keys::init(cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(840.)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    cx.new(|cx| {
                        // Product Workbench, with the original project mounted read-only by workflow.
                        // No persistent layout/hot-exit store and no new index process or network updater.
                        let editor =
                            EditorSettings::read(&*settings).expect("probe editor options");
                        let mut view = Workbench::build(
                            input.root.clone(),
                            Instant::now(),
                            LayoutStore::disabled(),
                            settings.clone(),
                            editor,
                            cx,
                        );
                        Shell::attach_window(&mut view, window, cx);
                        view.attach_semantic(
                            Some(Arc::new(ManualSemantic::ready(input.index.clone()))),
                            cx,
                        );
                        view.open_documents()
                            .open(
                                input.resource.clone(),
                                OpenOptions {
                                    preview_tab: false,
                                    ..Default::default()
                                },
                                Cancellation::default(),
                            )
                            .expect("open real source read-only by workflow");
                        view.code_view().update(cx, |code, _| {
                            code.five_layers.track_painted_version = true;
                        });
                        window.focus(&view.focus);
                        view
                    })
                },
            )
            .expect("native GPUI window");
        cx.spawn(async move |cx| {
            let executor = cx.background_executor().clone();
            let result = async {
                let until = Instant::now() + Duration::from_secs(40);
                let (view, code, seal) = loop {
                    let readiness = window
                        .update(cx, |view, _, cx| exact_for_open_file(view, &input, cx))
                        .map_err(|error| error.to_string())?;
                    match readiness {
                        Ok(info) => break info,
                        Err(reason) if Instant::now() > until => {
                            return Err(format!("snapshot/Exact not ready within 40s: {reason}"));
                        }
                        Err(_) => executor.timer(Duration::from_millis(50)).await,
                    }
                };
                window
                    .update(cx, |root, w, cx| {
                        let find = root.find_host().clone();
                        find.update(cx, |find, cx| find.show("var", w, cx));
                        code.update(cx, |v, _| {
                            v.five_layers.enabled = true;
                            v.five_layers.hide_overview = input.off == Some(4);
                        });
                        let info = json!({
                            "scale": w.scale_factor(),
                            "gpu": w.gpu_specs(),
                            "window_size": format!("{:?}", w.bounds().size),
                            "window_active": w.is_window_active(),
                            "exact_text_version": seal.version.0,
                            "exact_index_generation": seal.index_generation,
                            "exact_l2_tokens": seal.l2_tokens,
                        });
                        let run = Rc::new(RefCell::new(Replay {
                            code,
                            view,
                            input: input.clone(),
                            report: report.clone(),
                            info,
                            tick: 0,
                            proof: [0; 5],
                            measured_layers: BTreeMap::new(),
                            observed_same_frame: false,
                            bad_disabled_frames: 0,
                            cache_hits: 0,
                            syntax_glyphs: 0,
                            seal,
                            proof_lines: None,
                            seal_at_measurement: false,
                            started: Instant::now(),
                        }));
                        schedule(run, w);
                        w.refresh();
                    })
                    .map_err(|error| error.to_string())?;
                Ok::<(), String>(())
            }
            .await;
            if let Err(error) = result {
                *report.borrow_mut() = Some(json!({"error":error, "passed":false}));
                let _ = cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    let report = output
        .borrow_mut()
        .take()
        .ok_or("native probe exited without a report")?;
    std::fs::write(&input.report, serde_json::to_vec_pretty(&report)?)?;
    Ok(report["passed"] == true)
}

#[derive(Clone, Copy)]
struct SealedSnapshot {
    document: DocumentId,
    version: Version,
    index_generation: u64,
    l2_tokens: usize,
}

fn painted_snapshot(
    view: &Workbench,
    input: &Inputs,
    code: &Entity<CodeView>,
    cx: &App,
) -> std::result::Result<(DocumentId, Version), String> {
    if view.code_view().entity_id() != code.entity_id() {
        return Err("active CodeView changed".into());
    }
    let code = code.read(cx);
    if code.viewport().is_none()
        || code.last_frame().visible_lines == 0
        || code.last_frame().shaped == 0
    {
        return Err("missing visible shaped content in CodeView".into());
    }
    let document = view
        .shown_document(view.editor.focused, false)
        .ok_or("no opened Workbench document")?;
    if document.resource != input.resource {
        return Err("shown Workbench resource differs from the fixture".into());
    }
    if document.text.lines().known < input.anchor + SPAN as u64 + 64 {
        return Err("not enough published document lines for the fixed trajectory".into());
    }
    let version = document.text.version();
    let session_version = view
        .editing
        .saves
        .borrow()
        .file(document.id)
        .ok_or("editor session not attached")?
        .snapshot()
        .version();
    let code_version = code.version();
    let last_painted_version = code.five_layers.last_painted_version;
    if session_version != version
        || code_version != version
        || last_painted_version != Some(version.0)
    {
        return Err(format!(
            "version alignment: Workbench={} session={} CodeView={} previous actual paint={last_painted_version:?}",
            version.0, session_version.0, code_version.0,
        ));
    }
    Ok((document.id, version))
}

fn exact_for_open_file(
    view: &Workbench,
    input: &Inputs,
    cx: &Context<Workbench>,
) -> std::result::Result<(Entity<Workbench>, Entity<CodeView>, SealedSnapshot), String> {
    let code = view.code_view().clone();
    let (document, version) = painted_snapshot(view, input, &code, cx)?;
    let router = view.cs_router();
    let exact = router
        .semantic_tokens(&input.resource, version, &Cancellation::default())
        .map_err(|error| format!("Exact semantic query pending: {error}"))?;
    if exact.precision != Precision::Exact
        || exact.version != Some(version)
        || Some(exact.index_generation) != router.semantic_generation()
        || exact.value.is_empty()
    {
        return Err(format!(
            "Exact result mismatch: precision={:?} version={:?} generation={} tokens={}",
            exact.precision,
            exact.version,
            exact.index_generation,
            exact.value.len(),
        ));
    }
    Ok((
        cx.entity(),
        code,
        SealedSnapshot {
            document,
            version,
            index_generation: exact.index_generation,
            l2_tokens: exact.value.len(),
        },
    ))
}

struct Replay {
    code: Entity<CodeView>,
    view: Entity<Workbench>,
    input: Rc<Inputs>,
    report: Rc<RefCell<Option<Json>>>,
    info: Json,
    tick: usize,
    proof: [usize; 5],
    measured_layers: BTreeMap<Instant, [usize; 5]>,
    observed_same_frame: bool,
    bad_disabled_frames: usize,
    cache_hits: usize,
    syntax_glyphs: usize,
    seal: SealedSnapshot,
    proof_lines: Option<(u64, u64)>,
    seal_at_measurement: bool,
    started: Instant,
}

fn schedule(run: Rc<RefCell<Replay>>, window: &Window) {
    window.on_next_frame(move |w, cx| frame(run, w, cx));
}

fn frame(run: Rc<RefCell<Replay>>, window: &mut Window, cx: &mut App) {
    let mut r = run.borrow_mut();
    // Two complete verification rounds, two warmup rounds, two recorded rounds.
    let tick = r.tick;
    let verification = PERIOD * 2;
    let record_at = verification + WARMUP;
    let code = r.code.clone();
    if tick > 0 && tick <= verification {
        let view = code.read(cx);
        let counts = view.five_layers.counts();
        r.syntax_glyphs += view.five_layers.syntax_glyphs.get();
        r.cache_hits += usize::from(counts[0] > 0 && view.last_frame().minimap_cache_hit);
        let simultaneous = counts
            .iter()
            .enumerate()
            .all(|(i, count)| (*count > 0) == (r.input.off != Some(i)));
        if simultaneous && !r.observed_same_frame {
            let frame = view.last_frame();
            r.proof_lines = Some((frame.first_line, frame.last_line));
        }
        r.observed_same_frame |= simultaneous;
        let disabled_hit = r.input.off.is_some_and(|i| counts[i] != 0);
        r.bad_disabled_frames += usize::from(disabled_hit);
        for (total, value) in r.proof.iter_mut().zip(counts) {
            *total += value;
        }
    }

    if tick > record_at && tick <= record_at + SAMPLES {
        let view = code.read(cx);
        if let Some(end) = view.last_frame().end {
            r.measured_layers.insert(end, view.five_layers.counts());
        }
    }

    if tick == record_at {
        let view = r.view.read(cx);
        let stable = painted_snapshot(view, &r.input, &code, cx).and_then(|(document, version)| {
            if document == r.seal.document
                && version == r.seal.version
                && view.cs_router().semantic_generation() == Some(r.seal.index_generation)
            {
                Ok(())
            } else {
                Err(format!(
                    "seal changed during verification/warmup: version={} generation={:?}",
                    version.0,
                    view.cs_router().semantic_generation()
                ))
            }
        });
        if let Err(reason) = stable {
            let mut report = summarize(&r, &[], &[], FiveDecorationScrollDrawTotals::default());
            report["error"] = json!(reason);
            report["finished_trajectory"] = json!(false);
            *r.report.borrow_mut() = Some(report);
            cx.quit();
            return;
        }
        r.seal_at_measurement = true;
        window.set_five_decoration_phase_mode(FiveDecorationPhaseMode::Roots);
        window
            .start_five_decoration_chrome_probe(r.input.measure_sidebar, r.input.measure_draw_work);
    }

    if tick == record_at + SAMPLES || r.started.elapsed() > Duration::from_secs(70) {
        let frames = code.update(cx, |code, _| code.take_frame_samples());
        let workbench = r.view.read(cx);
        let ending_snapshot = painted_snapshot(workbench, &r.input, &code, cx);
        let ending_seal_matches = ending_snapshot.as_ref().is_ok_and(|&(document, version)| {
            document == r.seal.document
                && version == r.seal.version
                && workbench.cs_router().semantic_generation() == Some(r.seal.index_generation)
        });
        let find = workbench.find_host().read(cx);
        let find_visible = find.is_visible();
        let find_matches = find.model().matches().len();
        let (chrome_frames, draws, draw_work) = window.take_five_decoration_chrome_frames();
        let mut report = summarize(&r, &frames, &chrome_frames, draws);
        report["draw_work_diagnostic"] = draw_work_report(
            r.input.measure_draw_work,
            &frames,
            &chrome_frames,
            &draw_work,
            draws.draws,
        );
        report["find_visible"] = json!(find_visible);
        report["find_matches"] = json!(find_matches);
        report["ending_snapshot"] = json!({
            "matches_seal": ending_seal_matches,
            "version": ending_snapshot.as_ref().ok().map(|&(_, version)| version.0),
            "index_generation": workbench.cs_router().semantic_generation(),
            "error": ending_snapshot.err(),
        });
        report["finished_trajectory"] = json!(tick == record_at + SAMPLES);
        report["passed"] = json!(
            report["passed"] == true
                && ending_seal_matches
                && find_visible
                && find_matches > 1
                && tick == record_at + SAMPLES
        );
        *r.report.borrow_mut() = Some(report);
        cx.quit();
        return;
    }

    let anchor = r.input.anchor;
    // Keep the validation and warmup identical. The 192 recorded scroll steps both
    // use CodeView::set_scroll_position; only the refresh arm adds Window::refresh.
    let explicit_refresh = tick < record_at;
    r.tick += 1;
    drop(r);
    code.update(cx, |code, cx| {
        if tick == verification {
            code.five_layers.enabled = false;
        }
        if tick == record_at {
            code.five_layers.track_painted_version = false;
            code.five_layers.enabled = true;
            code.glyphs_painted.set(0);
            code.record_frames(true);
        }
        let phase = tick % PERIOD;
        let step = SPAN - SPAN.abs_diff(phase);
        code.set_scroll_position(
            ScrollPosition {
                top: (anchor + step as u64) as f64,
                x: 0.,
            },
            false,
            cx,
        );
    });
    schedule(run, window);
    if explicit_refresh {
        window.refresh();
    }
}

fn percentile(times: &[Duration], p: f64) -> Option<Duration> {
    if times.is_empty() {
        return None;
    }
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    Some(sorted[((sorted.len() as f64 * p).ceil() as usize).saturating_sub(1)])
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

fn draw_work_report(
    enabled: bool,
    frames: &[FrameStats],
    chrome: &[FiveDecorationChromeFrame],
    observations: &[FiveDecorationDrawWork],
    expected_draws: usize,
) -> Json {
    let by_end: BTreeMap<_, _> = chrome.iter().map(|f| (f.end, f.scroll.sequence)).collect();
    let code_by_draw: BTreeMap<_, _> = frames
        .iter()
        .enumerate()
        .filter_map(|(sample, f)| by_end.get(&f.end?).map(|&draw| (draw, sample)))
        .collect();
    let sequence_ok = observations
        .iter()
        .enumerate()
        .all(|(i, row)| row.sequence == i + 1);
    let matched = observations
        .iter()
        .filter(|row| code_by_draw.contains_key(&row.sequence))
        .count();
    let coverage_complete = enabled
        && frames.len() == SAMPLES
        && chrome.len() == SAMPLES
        && by_end.len() == SAMPLES
        && code_by_draw.len() == SAMPLES
        && matched == SAMPLES
        && observations.len() == expected_draws
        && sequence_ok;
    let strict_192 = coverage_complete
        && expected_draws == SAMPLES
        && observations.iter().enumerate().all(|(sample, row)| {
            code_by_draw.get(&row.sequence) == Some(&sample) && !row.refreshing
        });
    let scopes_complete = |row: &FiveDecorationDrawWork| {
        !row.invalid_rows
            && row.lists[0].calls == 1
            && row.lists[1].calls == 1
            && match row.outline_body {
                Some("list") => row.lists[2].calls == 1 && row.lists[3].calls == 1,
                Some("hint") => row.lists[2].calls == 0 && row.lists[3].calls == 0,
                _ => false,
            }
    };
    let list_scope_complete = coverage_complete && observations.iter().all(scopes_complete);
    let cycle_complete = list_scope_complete
        && observations.iter().all(|row| {
            row.draw.is_some_and(|draw| draw.cycles.is_some())
                && row
                    .lists
                    .iter()
                    .all(|list| list.calls == 0 || list.cycles.is_some())
        });
    let samples = observations
        .iter()
        .map(|row| {
            json!({
                "draw_sequence": row.sequence,
                "codeview_sample": code_by_draw.get(&row.sequence),
                "refreshing": row.refreshing,
                "draw": phase_delta(row.draw),
                "outline_body": row.outline_body,
                "list_scope_complete": scopes_complete(row),
                "invalid_rows": row.invalid_rows,
                "lists": row.lists.map(|list| json!({
                    "calls": list.calls,
                    "rows": (list.calls != 0).then_some(list.rows),
                    "wall_ms": (list.calls != 0).then(|| ms(list.wall)),
                    "thread_cycles": list.cycles,
                })),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "enabled": enabled,
        "list_order": ["explorer_visible", "explorer_sticky", "outline_visible", "outline_sticky"],
        "expected_draws": expected_draws,
        "draw_count": observations.len(),
        "paired_codeview_frames": matched,
        "unpaired_raw_draws": observations.len().saturating_sub(matched),
        "refreshing_draws": observations.iter().filter(|row| row.refreshing).count(),
        "coverage_complete": coverage_complete,
        "strict_192": strict_192,
        "list_scope_complete": list_scope_complete,
        "cycle_complete": cycle_complete,
        "off_overhead": "Off still enters the probe methods and evaluates mode/marker guards.",
        "scope": "ListView row construction and Window::draw only. These durations are not subdivisions of root paint.",
        "samples": samples,
    })
}

fn phase_delta(delta: Option<FiveDecorationPhaseDelta>) -> Json {
    delta.map_or(
        Json::Null,
        |d| json!({"wall_ms":ms(d.wall), "thread_cycles":d.cycles}),
    )
}

fn phase_trace(trace: FiveDecorationGapTrace) -> Json {
    json!({
        "codeview_gap": phase_delta(trace.total),
        "remaining_root_prepaint": phase_delta(trace.remaining_root_prepaint),
        "deferred_prepaint": phase_delta(trace.deferred_prepaint),
        "overlays_and_hit_test": phase_delta(trace.overlays_and_hit_test),
        "root_paint_before_code": phase_delta(trace.root_paint_before_code),
    })
}

fn frame_issues(frame: &FrameStats, expected: Version) -> Vec<&'static str> {
    let mut issues = Vec::new();
    if !frame.five_decoration_foreground {
        issues.push("window_not_foreground");
    }
    if frame.visible_lines == 0 {
        issues.push("no_visible_lines");
    }
    if frame.shaped == 0 {
        issues.push("no_shaped_lines");
    }
    if frame.glyphs == 0 {
        issues.push("no_glyphs");
    }
    if frame.text_version != expected.0 {
        issues.push("text_version_mismatch");
    }
    if frame.end.is_none() {
        issues.push("no_paint_end");
    }
    if frame.placeholders > 0 {
        issues.push("visible_lines_unshaped");
    }
    if frame.missing > 0 {
        issues.push("visible_lines_missing");
    }
    issues
}

fn chrome_residual(
    frame: &FiveDecorationChromeFrame,
    prefix: Option<FiveDecorationPhaseDelta>,
) -> Option<FiveDecorationPhaseDelta> {
    let mut timing = prefix?;
    if frame.invalid_scope {
        return None;
    }
    for region in frame.regions {
        let region = region?;
        timing.wall = timing.wall.checked_sub(region.timing.wall)?;
        timing.cycles = timing
            .cycles
            .zip(region.timing.cycles)
            .and_then(|(remaining, cycles)| remaining.checked_sub(cycles));
    }
    Some(timing)
}

fn sidebar_remainder(frame: &FiveDecorationChromeFrame) -> Option<FiveDecorationChromeSample> {
    if frame.invalid_sidebar_scope {
        return None;
    }
    let mut remaining = frame.regions[2]?;
    for child in frame.sidebar_children {
        let child = child?;
        remaining.timing.wall = remaining.timing.wall.checked_sub(child.timing.wall)?;
        remaining.timing.cycles = remaining
            .timing
            .cycles
            .zip(child.timing.cycles)
            .and_then(|(left, cycles)| left.checked_sub(cycles));
        for (left, count) in remaining.work.iter_mut().zip(child.work) {
            *left = left.checked_sub(count)?;
        }
    }
    Some(remaining)
}

fn chrome_sample(sample: FiveDecorationChromeSample) -> [Json; 2] {
    [phase_delta(Some(sample.timing)), json!(sample.work)]
}

fn chrome_trace(
    frame: &FiveDecorationChromeFrame,
    prefix: Option<FiveDecorationPhaseDelta>,
    measure_sidebar: bool,
) -> Json {
    json!({
        "regions": frame.regions.map(|sample| sample.map(chrome_sample)),
        "sidebar_children": measure_sidebar.then(|| json!({
            "regions": frame.sidebar_children.map(|sample| sample.map(chrome_sample)),
            "invalid_scope": frame.invalid_sidebar_scope,
            "remainder": sidebar_remainder(frame).map(chrome_sample),
        })),
        "invalid_scope": frame.invalid_scope,
        "draw": {
            "sequence": frame.scroll.sequence,
            "refreshing_at_draw_start": frame.scroll.refreshing_at_draw_start,
            "anyview_cache_attempts": frame.scroll.anyview_cache_attempts,
            "anyview_cache_attempts_while_refreshing": frame.scroll.anyview_cache_attempts_while_refreshing,
            "anyview_prepaint_reuses": frame.scroll.anyview_prepaint_reuses,
            "anyview_paint_reuses_before_code": frame.scroll.anyview_paint_reuses_before_code,
        },
        "unclassified_prefix": phase_delta(chrome_residual(frame, prefix)),
    })
}

fn summarize(
    r: &Replay,
    frames: &[FrameStats],
    chrome_frames: &[FiveDecorationChromeFrame],
    draws: FiveDecorationScrollDrawTotals,
) -> Json {
    let cpu = frames.iter().map(|frame| frame.cpu).collect::<Vec<_>>();
    let intervals = frames
        .windows(2)
        .filter_map(|pair| Some(pair[1].end?.saturating_duration_since(pair[0].end?)))
        .collect::<Vec<_>>();
    let over = cpu.iter().filter(|duration| **duration >= BUDGET).count();
    let mut tops = frames
        .iter()
        .map(|frame| frame.first_line)
        .collect::<Vec<_>>();
    tops.sort_unstable();
    tops.dedup();
    let placeholder_frames = frames
        .iter()
        .filter(|f| f.placeholders > 0 || f.missing > 0)
        .count();
    let full_viewport = tops.len() >= SPAN
        && frames.iter().all(|frame| {
            frame.visible_lines > 0
                && frame.shaped > 0
                && frame.glyphs > 0
                && frame.text_version == r.seal.version.0
                && frame.end.is_some()
        });
    let first_paint_end = frames.first().and_then(|frame| frame.end);
    let by_end: BTreeMap<_, _> = chrome_frames
        .iter()
        .map(|frame| (frame.end, frame))
        .collect();
    let mut complete_chrome_frames = 0;
    let mut matched_chrome_frames = 0;
    let mut recorded_sidebar_frames = 0;
    let mut complete_sidebar_frames = 0;
    let frame_data: Vec<_> = frames
        .iter()
        .map(|f| {
            let end_ms = first_paint_end
                .zip(f.end)
                .map(|(start, end)| ms(end.saturating_duration_since(start)));
            let prefix = f
                .five_decoration_gap
                .and_then(|trace| trace.root_paint_before_code);
            let chrome = f.end.and_then(|end| by_end.get(&end).copied());
            if let Some(frame) = chrome {
                matched_chrome_frames += 1;
                complete_chrome_frames += usize::from(
                    chrome_residual(frame, prefix).is_some_and(|delta| delta.cycles.is_some()),
                );
                recorded_sidebar_frames += usize::from(
                    frame.invalid_sidebar_scope
                        || frame.sidebar_children.iter().any(Option::is_some),
                );
                complete_sidebar_frames += usize::from(
                    sidebar_remainder(frame).is_some_and(|sample| sample.timing.cycles.is_some()),
                );
            }
            json!([
                ms(f.cpu),
                f.first_line,
                f.last_line,
                f.shaped,
                f.placeholders,
                f.missing,
                f.glyphs,
                f.minimap_cache_hit,
                f.text_version,
                f.visible_lines,
                f.known_lines,
                f.first_line_y,
                end_ms,
                ms(f.layout),
                ms(f.paint_gap),
                ms(f.paint),
                ms(f.guides_cpu),
                ms(f.links_cpu),
                ms(f.glyph_cpu),
                ms(f.gutter_cpu),
                ms(f.minimap_cpu),
                frame_issues(f, r.seal.version),
                f.five_decoration_gap.map(phase_trace),
                chrome.map(|frame| chrome_trace(frame, prefix, r.input.measure_sidebar)),
                f.five_decoration_foreground,
            ])
        })
        .collect();
    let version_mismatches = frames
        .iter()
        .filter(|frame| frame.text_version != r.seal.version.0)
        .count();
    let absent_ends = frames.iter().filter(|frame| frame.end.is_none()).count();
    let complete_phase_frames = frames
        .iter()
        .filter(|frame| {
            let Some(trace) = frame.five_decoration_gap else {
                return false;
            };
            let complete = |sample: Option<FiveDecorationPhaseDelta>| {
                sample.is_some_and(|d| d.cycles.is_some())
            };
            [
                trace.total,
                trace.remaining_root_prepaint,
                trace.deferred_prepaint,
                trace.overlays_and_hit_test,
                trace.root_paint_before_code,
            ]
            .into_iter()
            .all(complete)
        })
        .count();
    let coverage = r.observed_same_frame
        && r.bad_disabled_frames == 0
        && r.syntax_glyphs > 0
        && (r.input.off == Some(0) || r.cache_hits > 0);
    let measured_layer_counts: Vec<_> = frames
        .iter()
        .map(|frame| {
            frame
                .end
                .and_then(|end| r.measured_layers.get(&end).copied())
        })
        .collect();
    let matched_layer_frames = measured_layer_counts.iter().flatten().count();
    let measured_layer_coverage = matched_layer_frames == SAMPLES
        && r.measured_layers.len() == SAMPLES
        && measured_layer_counts.iter().flatten().any(|counts| {
            counts
                .iter()
                .enumerate()
                .all(|(i, count)| (*count > 0) == (r.input.off != Some(i)))
        })
        && measured_layer_counts
            .iter()
            .flatten()
            .all(|counts| r.input.off.is_none_or(|i| counts[i] == 0));
    json!({
        "passed": over == 0 && r.seal_at_measurement && coverage && full_viewport
            && measured_layer_coverage
            && frames.len() >= SAMPLES && placeholder_frames == 0,
        "schema": 7,
        "sidebar_probe": {
            "enabled":r.input.measure_sidebar,
            "region_order":["explorer_list", "outline_body"],
            "recorded_frames":recorded_sidebar_frames,
            "complete_frames":complete_sidebar_frames,
            "samples_complete":frames.len() == SAMPLES && matched_chrome_frames == SAMPLES &&
                if r.input.measure_sidebar {
                    recorded_sidebar_frames == SAMPLES && complete_sidebar_frames == SAMPLES
                } else {
                    recorded_sidebar_frames == 0 && complete_sidebar_frames == 0
                },
        },
        "scroll_redraw": {
            "arm":"notify",
            "draws":draws.draws, "draws_refreshing":draws.draws_refreshing,
            "draws_not_refreshing":draws.draws_not_refreshing,
            "codeview_frame_count":frames.len(),
            "matches_expected_frames":frames.len() == SAMPLES,
            "anyview_cache_attempts_on_codeview_frames":chrome_frames.iter().map(|frame| frame.scroll.anyview_cache_attempts).sum::<usize>(),
            "anyview_cache_attempts_while_refreshing_on_codeview_frames":chrome_frames.iter().map(|frame| frame.scroll.anyview_cache_attempts_while_refreshing).sum::<usize>(),
            "anyview_prepaint_reuses_on_codeview_frames":chrome_frames.iter().map(|frame| frame.scroll.anyview_prepaint_reuses).sum::<usize>(),
            "anyview_paint_reuses_before_code":chrome_frames.iter().map(|frame| frame.scroll.anyview_paint_reuses_before_code).sum::<usize>(),
        },
        "chrome_probe": {
            "enabled": true,
            "raw_frames":chrome_frames.len(),
            "matched_frame_end":matched_chrome_frames,
            "complete_frames":complete_chrome_frames,
            "timings_complete": !frames.is_empty() && chrome_frames.len() == frames.len()
                && matched_chrome_frames == frames.len() && complete_chrome_frames == frames.len(),
            "region_order":["title_bar", "activity_bar", "sidebar", "tab_header", "breadcrumbs"],
            "work_fields":["mouse_listeners", "accessed_element_states", "scene_operations",
                "quads", "monochrome_sprites", "polychrome_sprites", "window_control_hitboxes"],
        },
        "gap_probe": {
            "mode": "roots",
            "frames_with_complete_cycle_data": complete_phase_frames,
        },
        "snapshot_sealed_at_measurement": r.seal_at_measurement,
        "measured_layers": {
            "order": LAYERS,
            "counts_by_codeview_sample": measured_layer_counts,
            "matched_frames": matched_layer_frames,
            "distinct_observed_paint_ends": r.measured_layers.len(),
            "coverage_complete": measured_layer_coverage,
            "budget_evidence": false,
        },
        "variant": r.input.variant,
        "build_commit": option_env!("ROVE_BUILD_COMMIT"),
        "window": r.info,
        "track": {"anchor":r.input.anchor, "span":SPAN, "warmup":WARMUP, "requested_measurement_frames":SAMPLES},
        "verification": {
            "layer_order": LAYERS,
            "layer_draw_observation_totals": r.proof,
            "observed_simultaneously": r.observed_same_frame,
            "first_simultaneous_viewport": r.proof_lines,
            "disabled_layer_nonempty_frames": r.bad_disabled_frames,
            "minimap_drawn_cache_hit_frames": r.cache_hits,
            "tree_sitter_glyphs": r.syntax_glyphs,
            "passed": coverage,
        },
        "motion": {"distinct_first_lines":tops.len(), "first_lines":tops, "full_viewport":full_viewport,
            "placeholder_frames":placeholder_frames, "text_version_mismatch_frames":version_mismatches,
            "missing_paint_end_frames":absent_ends},
        "cpu_prepaint_to_editor_paint_ms": {
            "count":frames.len(), "median":percentile(&cpu,0.5).map(ms), "p99":percentile(&cpu,0.99).map(ms),
            "max":cpu.iter().copied().max().map(ms), "at_or_above_1ms":over
        },
        "frame_end_intervals_ms": {
            "count":intervals.len(), "median":percentile(&intervals,0.5).map(ms), "p99":percentile(&intervals,0.99).map(ms),
            "max":intervals.iter().copied().max().map(ms)
        },
        "frames": frame_data,
        "frame_fields": [
            "cpu_ms", "first_line", "last_line", "shaped", "placeholders", "missing", "glyphs",
            "minimap_cache_hit", "text_version", "visible_lines", "known_lines", "first_line_y",
            "paint_end_since_first_ms", "layout_ms", "paint_gap_ms", "paint_ms", "guides_ms",
            "links_ms", "glyph_ms", "gutter_ms", "minimap_overview_ms", "issues", "gap_probe",
            "chrome_probe", "foreground",
        ]
    })
}
