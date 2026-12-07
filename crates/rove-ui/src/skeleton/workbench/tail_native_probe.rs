//! Native Windows measurement of a large followed log while a separate process appends to it.
use super::*;
use std::{
    process::{Command, Stdio},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const TAIL_FRAME_CPU_P99_BUDGET: Duration = Duration::from_millis(3);

#[test]
#[ignore = "requires a native Windows window and a 200 MiB log fixture"]
fn r66_native_tail_replay() {
    replay(None);
}

#[test]
#[ignore = "requires a native Windows window; set ROVE_TAIL_PROBE_ENCODING and ROVE_TAIL_PROBE_SIZE"]
fn r381_native_encoded_tail_replay() {
    let encoding = std::env::var("ROVE_TAIL_PROBE_ENCODING").unwrap();
    let size = std::env::var("ROVE_TAIL_PROBE_SIZE").unwrap();
    assert!(matches!(encoding.as_str(), "gbk" | "utf-16le"));
    assert!(matches!(size.as_str(), "ordinary" | "huge"));
    replay(Some((encoding, size)));
}

fn replay(encoded: Option<(String, String)>) {
    let enforce_scale_budget = encoded.is_none();
    let fixture =
        PathBuf::from(std::env::var_os("ROVE_TAIL_PROBE_FIXTURE").expect("fixture directory"));
    let temp = tempfile::tempdir_in(&fixture).expect("disposable fixture on the same drive");
    let source = fixture.join("Editor.scale.log");
    let path = temp.path().join("replay-rove.log");
    let writer = temp.path().join("append-log.py");
    let timed_writer = std::env::var_os("ROVE_TAIL_PROBE_WRITER").map(PathBuf::from);
    let root = temp.path().to_owned();
    let user = tempfile::tempdir().unwrap();
    let row = "日志测试行 ABC\r\n";
    let source_bytes = if let Some((encoding, size)) = encoded.as_ref() {
        let threshold = if size == "huge" {
            4096
        } else {
            64 * 1024 * 1024
        };
        let setting = if encoding == "gbk" { "gbk" } else { "utf16le" };
        std::fs::write(
            user.path().join("settings.json"),
            format!(r#"{{"files.encoding":"{setting}","rove.largeFile.threshold":{threshold}}}"#),
        )
        .unwrap();
        let initial = row.repeat(8192);
        let raw = if encoding == "gbk" {
            encoding_rs::GBK.encode(&initial).0.into_owned()
        } else {
            [0xff, 0xfe]
                .into_iter()
                .chain(initial.encode_utf16().flat_map(u16::to_le_bytes))
                .collect()
        };
        std::fs::write(&path, raw).unwrap();
        std::fs::write(&writer, include_str!("tail_encoded_writer.py")).unwrap();
        initial.len() as u64
    } else {
        let bytes = source.metadata().unwrap().len();
        assert!(bytes >= 200 * 1024 * 1024);
        std::fs::copy(source, &path).expect("copy the immutable fixture");
        let default_writer = fixture.join("append-log.py");
        let writer_source = timed_writer.as_deref().unwrap_or(&default_writer);
        std::fs::copy(writer_source, &writer).expect("copy the append driver");
        bytes
    };
    let mut settings = rove_config::SettingsOptions::new(user.path(), user.path().join("backup"));
    settings.watch = None;
    let settings = Arc::new(rove_config::SettingsService::open(
        settings,
        crate::app_settings::registry().unwrap(),
    ));
    let result = Arc::new(Mutex::new(None));
    let report = result.clone();

    let wall_anchor = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let monotonic_anchor = Instant::now();
    let (_temp, _user) = (temp, user);
    Application::new().run(move |cx| {
        cx.text_system().add_fonts(vec![Cow::Borrowed(crate::shell::icons::FONT)]).unwrap();
        crate::keys::init(cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1200.), px(840.)), cx))),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let mut view = Workbench::with_settings(root.clone(), Instant::now(), LayoutStore::disabled(), settings.clone(), cx).unwrap();
                    Shell::attach_window(&mut view, window, cx);
                    view.open_documents().open(
                        Resource::Workspace(WorkspacePath::new("replay-rove.log").unwrap()),
                        OpenOptions::default(),
                        Cancellation::default(),
                    ).unwrap();
                    window.focus(&view.focus);
                    view
                })
            },
        ).unwrap();
        cx.spawn(async move |cx| {
            let executor = cx.background_executor().clone();
            let initial = Instant::now();
            let outcome: Result<Vec<(crate::code_view::FrameStats, bool)>, String> = async {
                loop {
                    let opened = window.update(cx, |view, _, _| view.active_large_file_document().is_some())
                        .map_err(|e| e.to_string())?;
                    if opened { break; }
                    if initial.elapsed() >= Duration::from_secs(30) {
                        return Err("initial large file did not open".to_owned());
                    }
                    executor.timer(Duration::from_millis(20)).await;
                }
                window.update(cx, |_, window, cx| {
                    let action = crate::keys::action_for(crate::follow_tail::FOLLOW).unwrap();
                    window.dispatch_action(action, cx);
                }).map_err(|e| e.to_string())?;
                let (base_document, base_version, base_bytes, base_lines, base_appends, base_reopens, base_metrics) = loop {
                    let value = window.update(cx, |view, _, cx| {
                        let Some(doc) = view.active_large_file_document() else { return (None, "no active large file".to_owned()) };
                        let lines = doc.text.lines();
                        let follows = view.shell.status_bar.get(crate::follow_tail::FOLLOW_STATUS).is_some();
                        let at_end = view.code_view().read(cx).viewport()
                            .is_some_and(|viewport| viewport.last_line + 1 >= lines.known);
                        let mapped = view.metadata.files.mapped(doc.id).is_some();
                        let ordinary = view.follow_tail.has_ordinary_baseline(doc.id);
                        let storage_matches = if let Some((encoding, size)) = &encoded {
                            let expected = if encoding == "gbk" { rove_buffer::Encoding::Gbk } else { rove_buffer::Encoding::Utf16Le };
                            let huge = size == "huge";
                            let saves = view.editing.saves.borrow();
                            let ordinary_ready = ordinary && saves.file(doc.id).is_some_and(|file| file.disk_stamp().is_some() && file.encoding() == &expected);
                            doc.metadata.encoding == expected && (doc.metadata.size == rove_buffer::SizeClass::Huge) == huge
                                && if huge { mapped } else { ordinary_ready && !mapped }
                        } else {
                            mapped
                        };
                        let state = (lines.complete && follows && at_end && storage_matches && view.follow_tail.has_disk_baseline(doc.id)).then(|| (
                            doc.id, doc.text.version(), doc.text.byte_len(), lines.known,
                            view.follow_tail.counts.appends, view.follow_tail.counts.reopens, view.follow_tail.counts.metrics,
                        ));
                        (state, format!("lines={lines:?}, follows={follows}, at_end={at_end}, encoding={:?}, size={:?}, mapped={mapped}, ordinary_baseline={ordinary}, reopens={}", doc.metadata.encoding, doc.metadata.size, view.follow_tail.counts.reopens))
                    }).map_err(|e| e.to_string())?;
                    if let (Some(value), _) = value { break value; }
                    if initial.elapsed() >= Duration::from_secs(30) {
                        return Err(format!("armed follow baseline did not finish indexing and displaying: {}", value.1));
                    }
                    executor.timer(Duration::from_millis(20)).await;
                };
                let valid_lines = if encoded.is_some() { base_lines == 8193 } else { base_lines >= 1_000_000 };
                if base_bytes != source_bytes || !valid_lines {
                    return Err(format!("unexpected fixture baseline: {base_bytes} bytes, {base_lines} lines"));
                }
                window.update(cx, |view, _, cx| {
                    view.code_view().update(cx, |code, _| code.record_frames(true));
                }).map_err(|e| e.to_string())?;
                executor.timer(Duration::from_millis(350)).await;
                let launch = Instant::now();
                let mut command = Command::new("python");
                command.arg(&writer).arg(&path);
                let ready = writer.with_extension("ready");
                if let Some((encoding, _)) = encoded.as_ref() {
                    command.arg(encoding).arg(&ready).stdin(Stdio::piped());
                } else {
                    command.args(["--seconds", "10"]);
                }
                let mut child = command
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn().map_err(|e| e.to_string())?;
                let started = if encoded.is_some() {
                    while !ready.exists() {
                        if child.try_wait().map_err(|e| e.to_string())?.is_some()
                            || launch.elapsed() >= Duration::from_secs(60) {
                            let _ = child.kill();
                            let output = child.wait_with_output().map_err(|e| e.to_string())?;
                            return Err(format!("writer failed to arm: {} {}", output.status, String::from_utf8_lossy(&output.stderr)));
                        }
                        executor.timer(Duration::from_millis(20)).await;
                    }
                    let start = Instant::now();
                    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"G").map_err(|e| e.to_string())?;
                    println!("R381_WRITER_STARTUP elapsed_ms={}", launch.elapsed().as_millis());
                    start
                } else {
                    launch
                };
                let mut samples = Vec::new();
                let mut off_tail_frames = 0;
                let mut writer_updates = [0; 4];
                let mut observed_updates = 0;
                let mut previous_version = base_version.0;
                let until = started + Duration::from_secs(15);
                loop {
                    executor.timer(Duration::from_millis(40)).await;
                    let (frames, lines, bytes, follows, appended, reopened, metrics, at_end) = window
                        .update(cx, |view, _, cx| {
                            let document = view.active_large_file_document().unwrap();
                            let lines = document.text.lines().known;
                            let follows = view.shell.status_bar.get(crate::follow_tail::FOLLOW_STATUS)
                                .is_some_and(|entry| entry.text == "跟随末尾");
                            let code = view.code_view();
                            let at_end = code.read(cx).viewport().is_some_and(|vp| vp.last_line + 1 >= lines);
                            let frames = code.update(cx, |code, _| code.take_frame_samples());
                            (frames, lines, document.text.byte_len(), follows, view.follow_tail.counts.appends, view.follow_tail.counts.reopens, view.follow_tail.counts.metrics, at_end)
                        }).map_err(|e| e.to_string())?;
                    let appended = appended - base_appends;
                    let reopened = reopened - base_reopens;
                    let writing = child.try_wait().map_err(|e| e.to_string())?.is_none();
                    for frame in frames {
                        if frame.text_version <= base_version.0 {
                            continue;
                        }
                        let new_snapshot = previous_version != frame.text_version;
                        samples.push((frame, new_snapshot));
                        off_tail_frames += usize::from(frame.last_line + 1 < frame.known_lines);
                        if new_snapshot {
                            observed_updates += 1;
                            previous_version = frame.text_version;
                            if writing {
                                let elapsed = frame.end.unwrap().saturating_duration_since(started);
                                let quarter = (elapsed.as_millis() / 2_500).min(3) as usize;
                                writer_updates[quarter] += 1;
                            }
                        }
                    }
                    if !writing && lines == base_lines + 10_000 && at_end && follows
                    {
                        let output = child.wait_with_output().map_err(|e| e.to_string())?;
                        println!("R66_NATIVE_WRITER {}", String::from_utf8_lossy(&output.stdout).trim());
                        println!("R66_APPEND_WORK full_read_attempts={} verified_prefix_bytes={} decoder_input_bytes={} decoded_utf8_bytes={}", metrics.full_read_attempts - base_metrics.full_read_attempts, metrics.verified_prefix_bytes - base_metrics.verified_prefix_bytes, metrics.decoder_input_bytes - base_metrics.decoder_input_bytes, metrics.decoded_utf8_bytes - base_metrics.decoded_utf8_bytes);
                        let prefix_time = metrics.verified_prefix_time - base_metrics.verified_prefix_time;
                        println!("R396_PREFIX_IO logical_bytes={} background_hash_ns={}", metrics.verified_prefix_bytes - base_metrics.verified_prefix_bytes, prefix_time.as_nanos());
                        if !output.status.success() || reopened != 0 || appended == 0 || metrics.full_read_attempts != base_metrics.full_read_attempts {
                            return Err(format!("writer/append counters: {:?}, appends={appended} reopens={reopened} full_read_attempts={}", output.status, metrics.full_read_attempts - base_metrics.full_read_attempts));
                        }
                        if let Some((encoding, _)) = encoded.as_ref() {
                            let row_bytes = if encoding == "gbk" { encoding_rs::GBK.encode(row).0.len() } else { row.encode_utf16().count() * 2 };
                            let raw_appended = row_bytes as u64 * 10_000;
                            let decoded_input = metrics.decoder_input_bytes - base_metrics.decoder_input_bytes;
                            if decoded_input < raw_appended || metrics.decoded_utf8_bytes - base_metrics.decoded_utf8_bytes < 10_000 * row.len() as u64 {
                                return Err(format!("decoder counters omit appended bytes: encoding={encoding}, raw_appended={raw_appended}, base={base_metrics:?} final={metrics:?}"));
                            }
                            println!("R381_APPEND_INPUT raw_appended={raw_appended} repeated_decoder_bytes={}", decoded_input - raw_appended);
                        }
                        println!("R66_NATIVE_STATE base_bytes={base_bytes} final_bytes={bytes} base_lines={base_lines} final_lines={lines} append_indexes={appended} full_reopens={reopened} observed_updates={observed_updates} writer_active_updates_by_quartile={writer_updates:?} off_tail_frames={off_tail_frames}");
                        if writer_updates.iter().any(|&updates| updates < 3) || off_tail_frames != 0 {
                            return Err("writing must update the painted tail throughout all four quarters".into());
                        }
                        break;
                    }
                    if Instant::now() >= until {
                        let _ = child.kill();
                        let output = child.wait_with_output().map_err(|e| e.to_string())?;
                        let disk_len = path.metadata().map(|meta| meta.len()).ok();
                        return Err(format!(
                            "tail did not settle: {lines} vs {}; disk_bytes={disk_len:?} visible_bytes={bytes} follows={follows} at_end={at_end} appends={appended} reopens={reopened} verified_prefix_bytes={} decoder_input_bytes={} writing_at_timeout={writing} writer_status={} stdout={} stderr={}",
                            base_lines + 10_000,
                            metrics.verified_prefix_bytes - base_metrics.verified_prefix_bytes,
                            metrics.decoder_input_bytes - base_metrics.decoder_input_bytes,
                            output.status,
                            String::from_utf8_lossy(&output.stdout),
                            String::from_utf8_lossy(&output.stderr),
                        ));
                    }
                }
                window.update(cx, |view, _, cx| {
                    view.code_view().update(cx, |code, _| code.record_frames(false));
                }).map_err(|e| e.to_string())?;
                if let Some((encoding, size)) = encoded.as_ref() {
                    window.update(cx, |view, _, _| {
                        let document = view.active_large_file_document().unwrap();
                        let huge = document.metadata.size == rove_buffer::SizeClass::Huge;
                        if huge != (size == "huge") {
                            return Err(format!("unexpected final size class: {:?}", document.metadata.size));
                        }
                        let expected = row.repeat(8192 + 10000);
                        let range = rove_base::Span::new(rove_base::ByteOffset(0), rove_base::ByteOffset(document.text.byte_len())).unwrap();
                        let mut actual = String::new();
                        document.text.visit_chunks(range, &mut |chunk| actual.push_str(chunk)).map_err(|e| e.to_string())?;
                        if actual != expected {
                            let mismatch = actual.bytes().zip(expected.bytes()).position(|(a, b)| a != b)
                                .unwrap_or(actual.len().min(expected.len()));
                            return Err(format!("final UTF-8 text differs at byte {mismatch}; actual_bytes={} expected_bytes={}", actual.len(), expected.len()));
                        }
                        println!("R381_NATIVE encoding={encoding} size={size} raw_bytes={} utf8_bytes={}", path.metadata().unwrap().len(), actual.len());
                        Ok(())
                    }).map_err(|e| e.to_string())??;
                    return Ok(samples);
                }
                let mut rotation = Command::new("python")
                    .arg(writer)
                    .arg(&path)
                    .args(["--seconds", "4", "--rotation", "rename-create"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                let limit = Instant::now() + Duration::from_secs(12);
                loop {
                    if rotation.try_wait().map_err(|e| e.to_string())?.is_some() {
                        break;
                    }
                    if Instant::now() >= limit {
                        let _ = rotation.kill();
                        let _ = rotation.wait();
                        return Err("native rotation writer timed out".into());
                    }
                    executor.timer(Duration::from_millis(40)).await;
                }
                let output = rotation.wait_with_output().map_err(|e| e.to_string())?;
                if !output.status.success() {
                    return Err(format!("native rotation writer failed: {}", String::from_utf8_lossy(&output.stderr)));
                }
                let disk = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                if !disk.starts_with("ROTATED_LOG ") || !disk.lines().last().is_some_and(|line| line.starts_with("TAIL_PROBE 0000003999 ")) {
                    return Err("rotation script did not install the expected file".into());
                }
                loop {
                    let converged = window.update(cx, |view, _, cx| {
                        let Some(document) = view.active_large_file_document() else { return false; };
                        let expected = Resource::Workspace(WorkspacePath::new("replay-rove.log").unwrap());
                        let follows = view.shell.status_bar.get(crate::follow_tail::FOLLOW_STATUS)
                            .is_some_and(|entry| entry.text == "跟随末尾");
                        let lines = document.text.lines();
                        let at_end = view.code_view().read(cx).viewport()
                            .is_some_and(|viewport| viewport.last_line + 1 >= lines.known);
                        if document.id != base_document || document.resource != expected
                            || !follows || !at_end || !lines.complete
                            || view.follow_tail.counts.reopens <= base_reopens
                            || document.text.byte_len() != disk.len() as u64
                        {
                            return false;
                        }
                        let mut text = String::new();
                        let range = rove_base::Span::new(rove_base::ByteOffset(0), rove_base::ByteOffset(disk.len() as u64)).unwrap();
                        document.text.visit_chunks(range, &mut |chunk| text.push_str(chunk)).is_ok()
                            && text == disk
                    }).map_err(|e| e.to_string())?;
                    if converged {
                        println!("R66_NATIVE_ROTATION {}", String::from_utf8_lossy(&output.stdout).trim());
                        break;
                    }
                    if Instant::now() >= limit {
                        return Err("the original followed path did not converge to the replacement's bytes and visible tail".into());
                    }
                    executor.timer(Duration::from_millis(40)).await;
                }
                Ok(samples)
            }.await;
            *report.lock().unwrap() = Some(outcome);
            cx.update(|cx| cx.quit()).unwrap();
        }).detach();
    });
    let mut samples = result
        .lock()
        .unwrap()
        .take()
        .expect("the native probe completed")
        .unwrap();
    assert!(
        samples.len() >= 20,
        "insufficient measured frames: {}",
        samples.len()
    );
    if timed_writer.is_some() && enforce_scale_budget {
        let actual_wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let predicted_wall = wall_anchor + monotonic_anchor.elapsed();
        println!(
            "R396_CLOCK_DRIFT_NS {}",
            actual_wall.as_nanos().abs_diff(predicted_wall.as_nanos())
        );
        for (frame, _) in &samples {
            if let Some(end) = frame.end {
                let elapsed = end.duration_since(monotonic_anchor);
                println!(
                    "R396_FRAME utc_ns={} first_line={} last_line={} known_lines={} version={} placeholders={} missing={}",
                    (wall_anchor + elapsed).as_nanos(),
                    frame.first_line,
                    frame.last_line,
                    frame.known_lines,
                    frame.text_version,
                    frame.placeholders,
                    frame.missing,
                );
            }
        }
    }
    samples.sort_by_key(|(frame, _)| frame.cpu);
    let ms = |duration: Duration| duration.as_secs_f64() * 1_000.0;
    let p50 = ms(samples[samples.len() / 2].0.cpu);
    // Nearest rank: the smallest observed frame time covering 99% of samples.
    let p99_rank = (samples.len() * 99).div_ceil(100);
    let p99_cpu = samples[p99_rank - 1].0.cpu;
    let p99 = ms(p99_cpu);
    let p99_budget_ms = ms(TAIL_FRAME_CPU_P99_BUDGET);
    let max = ms(samples.last().unwrap().0.cpu);
    let over = samples
        .iter()
        .filter(|(frame, _)| frame.cpu >= TAIL_FRAME_CPU_P99_BUDGET)
        .count();
    let over_on_new_snapshot = samples
        .iter()
        .filter(|(frame, new_snapshot)| *new_snapshot && frame.cpu >= TAIL_FRAME_CPU_P99_BUDGET)
        .count();
    let repeated_fully_shaped = samples
        .iter()
        .filter(|(frame, new_snapshot)| !*new_snapshot && frame.shaped == frame.visible_lines)
        .count();
    println!(
        "R66_NATIVE_FRAMES frames={} p50_ms={p50:.3} p99_ms={p99:.3} max_ms={max:.3} p99_budget_ms={p99_budget_ms:.3} scale_budget_enforced={enforce_scale_budget} over_budget={over} over_budget_on_new_snapshot={over_on_new_snapshot} repeated_fully_shaped={repeated_fully_shaped}",
        samples.len()
    );
    for (frame, new_snapshot) in samples.iter().rev().take(5) {
        println!(
            "R66_NATIVE_SLOW_FRAME cpu_ms={:.3} layout_ms={:.3} gap_ms={:.3} paint_ms={:.3} glyph_ms={:.3} gutter_ms={:.3} guides_ms={:.3} minimap_ms={:.3} links_ms={:.3} glyphs={} visible_lines={} shaped={} placeholders={} missing={} new_snapshot={new_snapshot}",
            ms(frame.cpu),
            ms(frame.layout),
            ms(frame.paint_gap),
            ms(frame.paint),
            ms(frame.glyph_cpu),
            ms(frame.gutter_cpu),
            ms(frame.guides_cpu),
            ms(frame.minimap_cpu),
            ms(frame.links_cpu),
            frame.glyphs,
            frame.visible_lines,
            frame.shaped,
            frame.placeholders,
            frame.missing,
        );
    }
    if enforce_scale_budget {
        assert!(
            p99_cpu < TAIL_FRAME_CPU_P99_BUDGET,
            "continuous following frame CPU p99 {p99:.3} ms must be below {p99_budget_ms:.3} ms"
        );
    }
}
