//! #62 在工作台分发编辑器缓冲区事务和关闭文件的后台原子写入。
use super::*;
use crate::{
    code_view::TextEdited,
    feedback::{Feedback, FeedbackService, Severity},
    search::{
        replace::{
            self, ApplyRequest, DiskUndo, Failure, OpenDiskBaseline, OpenDiskUndo, OpenFile,
            OpenRecovery, Origin, PreviewRequest, SourceFormat,
        },
        view::{RemainingLines, ReplacementEvent, Report},
    },
};
use rove_buffer::{
    edit::{AppliedEdit, Transaction},
    save::{WriteError, WriteOptions},
    TextSource,
};
use std::path::Path;

#[derive(Default)]
pub(super) struct ReplacementBatch {
    running: bool,
    undo: Vec<(WorkspacePath, Undo)>,
    // A batch may still be applying other files when this document is saved.
    save_receipts: BTreeMap<DocumentId, std::sync::Weak<ReplacementSave>>,
}

struct ReplacementSave {
    version: Version,
    path: PathBuf,
    bytes: std::sync::Mutex<Option<Arc<[u8]>>>,
}

enum Undo {
    Open(OpenUndo),
    Disk(DiskUndo),
}

struct OpenUndo {
    document: DocumentId,
    marker: u64,
    version: Version,
    after: Arc<rove_buffer::RopeText>,
    disk: OpenDiskUndo,
    save: Arc<ReplacementSave>,
}

impl Workbench {
    pub(super) fn replacement_event(&mut self, event: &ReplacementEvent, cx: &mut Context<Self>) {
        match event {
            ReplacementEvent::Preview(request) if request.root == self.root => {
                self.build_replace_preview(request.clone(), cx);
            }
            ReplacementEvent::Apply(request) if !self.replacement.running => {
                self.apply_replacements(request.clone(), cx);
            }
            ReplacementEvent::Undo
                if !self.replacement.running && !self.replacement.undo.is_empty() =>
            {
                self.undo_replacements(cx);
            }
            _ => {}
        }
    }

    fn build_replace_preview(&self, request: PreviewRequest, cx: &mut Context<Self>) {
        let saves = self.editing.saves.borrow();
        let mut opened = BTreeMap::new();
        for node in &request.files {
            let path = &node.path;
            let absolute = self.root.join(path.as_str());
            let Some(id) = saves.document_for(&absolute) else {
                continue;
            };
            let Some(file) = saves.file(id) else {
                continue;
            };
            opened.insert(
                path.clone(),
                OpenFile {
                    id,
                    text: file.snapshot(),
                    read_only: !file.session().buffer().read_only().is_empty(),
                    dirty: file.is_dirty(),
                    eol: file.session().buffer().eol(),
                    recovery: file
                        .is_dirty()
                        .then(|| {
                            let disk = file.disk_stamp()?.clone();
                            let marker = file.saved_marker();
                            let history = file.session().undo_snapshot(usize::MAX);
                            if !history.reaches(marker) {
                                return None;
                            }
                            let mut from = 0;
                            if marker != 0 {
                                from = history.undo.iter().position(|unit| unit.id == marker)? + 1;
                            }
                            let steps = history
                                .undo
                                .into_iter()
                                .skip(from)
                                .flat_map(|unit| unit.steps.into_iter().map(|step| step.forward))
                                .collect();
                            Some(OpenRecovery { disk, steps })
                        })
                        .flatten(),
                },
            );
        }
        drop(saves);
        let serial = request.serial;
        let settings = self.settings.clone();
        let task = cx
            .background_executor()
            .spawn(async move { replace::prepare_preview(&request, &opened, settings).ok() });
        let search = self.search.downgrade();
        cx.spawn(async move |_, cx| {
            let preview = task.await;
            let _ = search.update(cx, |view, cx| {
                view.receive_replace_preview(serial, preview, cx)
            });
        })
        .detach();
    }

    fn apply_replacements(&mut self, request: ApplyRequest, cx: &mut Context<Self>) {
        self.replacement.running = true;
        let settings = self.settings.clone();
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let mut report = Report {
                skipped: request.skipped,
                failed: request.stale,
                ..Default::default()
            };
            let mut undo = Vec::new();
            let mut busy = Vec::new();
            let mut read_only = Vec::new();
            for mut plan in request.plans {
                if request.cancel.check().is_err() {
                    report.cancelled = true;
                    break;
                }
                // 用户可能在预览之后更新只读设置。旧计划的可写判断不能授权这次事务。
                let Ok(rules) = rove_workspace::WorkspaceConfig::from_settings(settings.as_ref())
                else {
                    report.failed.push(plan.path);
                    continue;
                };
                if !rules
                    .readonly
                    .evaluate(plan.path.as_str(), false)
                    .is_empty()
                {
                    report.skipped.push(plan.path);
                    continue;
                }
                let Ok(policy) = rove_buffer::SizePolicy::read(settings.as_ref()) else {
                    report.failed.push(plan.path);
                    continue;
                };
                let changes = std::mem::take(&mut plan.changes);
                let (changes, transaction) = cx
                    .background_executor()
                    .spawn(async move {
                        let transaction = replace::transaction(changes.clone());
                        (changes, transaction)
                    })
                    .await;
                plan.changes = changes;
                if request.cancel.check().is_err() {
                    report.cancelled = true;
                    break;
                }
                let tx = match transaction {
                    Ok(tx) if tx.is_empty() => {
                        report.applied.insert(plan.path, plan.changes);
                        continue;
                    }
                    Ok(tx) => tx.verbatim(),
                    Err(_) => {
                        report.failed.push(plan.path);
                        continue;
                    }
                };
                let result = match plan.origin {
                    Origin::Open(document, version) => {
                        let path = root.join(plan.path.as_str());
                        let before = this
                            .update(cx, |wb, _| wb.open_disk_baseline(&path, document, version))
                            .unwrap_or(Err(Failure::Changed));
                        match before {
                            Ok(before) if before.text.byte_len() >= policy.huge_bytes => {
                                Err(Failure::Skipped)
                            }
                            Ok(before) => {
                                let cancel = request.cancel.clone();
                                let capture_root = root.clone();
                                let backup = cx
                                    .background_executor()
                                    .spawn(async move {
                                        OpenDiskUndo::capture(
                                            &capture_root,
                                            path,
                                            before,
                                            policy.huge_bytes,
                                            &cancel,
                                        )
                                    })
                                    .await;
                                match backup {
                                    Ok(_) if request.cancel.check().is_err() => {
                                        Err(Failure::Cancelled)
                                    }
                                    Ok(backup) => {
                                        let updated = this.update(cx, |wb, cx| {
                                            if wb.root != root {
                                                return Err(Failure::Changed);
                                            }
                                            wb.apply_open_replacement(&plan.path, (document, version), tx, backup, cx)
                                        }).unwrap_or(Err(Failure::Changed));
                                        match updated {
                                            Ok((open, edits)) => {
                                                let remaining = std::mem::take(&mut plan.remaining);
                                                let refresh = if remaining.is_empty() {
                                                    None
                                                } else {
                                                    let after = open.after.clone();
                                                    let query = request.query.clone();
                                                    let settings = settings.clone();
                                                    cx.background_executor().spawn(async move {
                                                        let config = rove_search::SearchConfig::from_settings(settings);
                                                        let mut matcher = rove_search::engine::ReplacementMatcher::new(
                                                            &query,
                                                            &config,
                                                            Cancellation::default(),
                                                        ).ok()?;
                                                        let lines = replace::remaining_lines(
                                                            &mut matcher,
                                                            after.as_ref(),
                                                            edits.first()?,
                                                            &remaining,
                                                        ).ok()?;
                                                        Some(RemainingLines {
                                                            lines,
                                                            open_result: Some(document),
                                                        })
                                                    }).await
                                                };
                                                Ok((Undo::Open(open), refresh))
                                            }
                                            Err(error) => Err(error),
                                        }
                                    },
                                    Err(error) => Err(error),
                                }
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Origin::Disk(source) if source.stamp.len >= policy.huge_bytes => {
                        Err(Failure::Skipped)
                    }
                    Origin::Disk(source) => {
                        let may_write = this
                            .update(cx, |wb, _| {
                                wb.root == root && !wb.is_path_open(&source.path)
                            })
                            .unwrap_or(false);
                        if may_write {
                            let cancel = request.cancel.clone();
                            let settings = settings.clone();
                            let query = request.query.clone();
                            let remaining = std::mem::take(&mut plan.remaining);
                            cx.background_executor()
                                .spawn(async move {
                                    DiskUndo::apply(
                                        source,
                                        &tx,
                                        (!remaining.is_empty())
                                            .then_some((&query, remaining.as_slice())),
                                        settings,
                                        &WriteOptions::default(),
                                        &cancel,
                                    )
                                    .map(|(undo, remaining)| {
                                        let remaining = remaining.map(|lines| RemainingLines {
                                            lines,
                                            open_result: None,
                                        });
                                        (Undo::Disk(undo), remaining)
                                    })
                                })
                                .await
                        } else {
                            Err(Failure::Changed)
                        }
                    }
                };
                match result {
                    Ok((entry, remaining)) => {
                        if let Some(remaining) = remaining {
                            report.remaining_lines.insert(plan.path.clone(), remaining);
                        }
                        undo.push((plan.path.clone(), entry));
                        report.applied.insert(plan.path, plan.changes);
                    }
                    Err(Failure::Cancelled) => {
                        report.cancelled = true;
                        break;
                    }
                    Err(Failure::Skipped) => report.skipped.push(plan.path),
                    Err(Failure::Write(WriteError::ReadOnly)) => {
                        read_only.push(plan.path.clone());
                        report.failed.push(plan.path);
                    }
                    Err(Failure::Write(WriteError::Busy { .. })) => {
                        busy.push(plan.path.clone());
                        report.failed.push(plan.path);
                    }
                    Err(_) => report.failed.push(plan.path),
                }
            }
            let _ = this.update(cx, |wb, cx| {
                wb.replacement.running = false;
                if !undo.is_empty() {
                    wb.replacement.undo = undo;
                }
                wb.replace_receipt(&report);
                wb.replace_write_notice("search.replace.busyFiles", &busy);
                wb.replace_write_notice("search.replace.readOnlyFiles", &read_only);
                let can_undo = !wb.replacement.undo.is_empty();
                wb.search.update(cx, |view, cx| {
                    view.finish_replacement(request.serial, report, can_undo, cx)
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn is_path_open(&self, path: &Path) -> bool {
        self.editing.saves.borrow().document_for(path).is_some()
    }

    fn path_has_unpersisted_edits(&self, path: &Path) -> bool {
        let saves = self.editing.saves.borrow();
        saves.document_for(path).is_some_and(|id| {
            saves.file(id).is_some_and(|file| {
                file.is_dirty() || !file.session().buffer().read_only().is_empty()
            })
        })
    }

    fn open_disk_baseline(
        &self,
        path: &Path,
        document: DocumentId,
        version: Version,
    ) -> Result<OpenDiskBaseline, Failure> {
        let saves = self.editing.saves.borrow();
        let file = saves.file(document).ok_or(Failure::Changed)?;
        let text = file.snapshot();
        if file.path() != Some(path) || text.version() != version {
            return Err(Failure::Changed);
        }
        if !file.session().buffer().read_only().is_empty() {
            return Err(Failure::Skipped);
        }
        Ok(OpenDiskBaseline {
            text,
            stamp: file.disk_stamp().cloned().ok_or(Failure::Changed)?,
            format: SourceFormat {
                encoding: file.encoding().clone(),
                bom: file.bom(),
            },
            dirty: file.is_dirty(),
        })
    }

    fn apply_open_replacement(
        &mut self,
        path: &WorkspacePath,
        (document, version): (DocumentId, Version),
        transaction: Transaction,
        disk: OpenDiskUndo,
        cx: &mut Context<Self>,
    ) -> Result<(OpenUndo, Arc<[AppliedEdit]>), Failure> {
        let (result, edited) = {
            let mut saves = self.editing.saves.borrow_mut();
            let file = saves.file_mut(document).ok_or(Failure::Changed)?;
            if file.path() != Some(disk.path.as_path()) || file.snapshot().version() != version {
                return Err(Failure::Changed);
            }
            let session = file.session_mut();
            if !session.buffer().read_only().is_empty() {
                return Err(Failure::Skipped);
            }
            let before = session.snapshot();
            session.push_undo_stop();
            let applied = session.edit(transaction, Instant::now())?;
            session.push_undo_stop();
            let after = session.snapshot();
            (
                OpenUndo {
                    document,
                    marker: session.history_marker(),
                    version: session.buffer().version(),
                    after: after.clone(),
                    save: Arc::new(ReplacementSave {
                        version: after.version(),
                        path: disk.path.clone(),
                        bytes: Default::default(),
                    }),
                    disk,
                },
                replacement_notice(before, after, Arc::from([applied])),
            )
        };
        self.replacement
            .save_receipts
            .retain(|_, receipt| receipt.strong_count() != 0);
        self.replacement
            .save_receipts
            .insert(document, Arc::downgrade(&result.save));
        let edits = edited.edits.clone();
        self.sync_replacement_edit(path, document, edited, cx);
        Ok((result, edits))
    }

    pub(super) fn note_replacement_save(
        &self,
        document: DocumentId,
        result: &rove_buffer::save::SaveResult,
    ) {
        let Some(receipt) = self
            .replacement
            .save_receipts
            .get(&document)
            .and_then(std::sync::Weak::upgrade)
        else {
            return;
        };
        if let Some((version, path, bytes)) = result.written_snapshot() {
            if version == receipt.version && path == receipt.path {
                *receipt.bytes.lock().unwrap() = Some(bytes.clone());
            }
        }
    }

    fn sync_replacement_edit(
        &mut self,
        path: &WorkspacePath,
        document: DocumentId,
        edited: TextEdited,
        cx: &mut Context<Self>,
    ) {
        self.bookmark_edit(path, &edited, cx);
        self.basket_text_edited(path, &edited, cx);
        let incremental_structure = self
            .structured
            .documents
            .contains_key(&document)
            .then(|| edited.combined())
            .flatten();
        if let Some(edit) = incremental_structure {
            self.note_structure_edit(document, edit);
        }
        self.sync_document_from_session(document, cx);
        self.refresh_replaced_structure(document, cx);
        if let Some(edit) = edited.combined {
            let states = self.nav.router.buffers();
            let version = edited.after.version();
            if states
                .edited_from_snapshot(
                    path,
                    edited.before.as_ref(),
                    edit.before,
                    &edit.old,
                    &edit.new,
                    edited.after,
                )
                .is_ok()
            {
                self.nav.buffers.note_edited(path, document, version);
            }
        }
        self.note_hot_exit_edit(document, cx);
        cx.notify();
    }

    fn undo_replacements(&mut self, cx: &mut Context<Self>) {
        self.replacement.running = true;
        let undo = std::mem::take(&mut self.replacement.undo);
        let cancel = Cancellation::default();
        let settings = self.settings.clone();
        let root = self.root.clone();
        self.search
            .update(cx, |view, cx| view.start_undo(cancel.clone(), cx));
        cx.spawn(async move |this, cx| {
            let mut retained = Vec::new();
            let mut report = Report::default();
            let mut succeeded = 0;
            for (path, entry) in undo {
                if cancel.check().is_err() {
                    report.cancelled = true;
                    retained.push((path, entry));
                    continue;
                }
                let may_undo = rove_workspace::WorkspaceConfig::from_settings(settings.as_ref())
                    .is_ok_and(|rules| rules.readonly.evaluate(path.as_str(), false).is_empty());
                if !may_undo {
                    report.failed.push(path.clone());
                    retained.push((path, entry));
                    continue;
                }
                let result = match entry {
                    Undo::Open(mut open) => {
                        let result = this
                            .update(cx, |wb, cx| {
                                if wb.root != root {
                                    return Err(Failure::Changed);
                                }
                                match wb.try_undo_open(&path, &open, cx)? {
                                    true => Ok(true),
                                    false if wb.path_has_unpersisted_edits(&open.disk.path) => {
                                        Err(Failure::Changed)
                                    }
                                    false => Ok(false),
                                }
                            })
                            .unwrap_or(Err(Failure::Changed));
                        match result {
                            Ok(true) => None,
                            Err(_) => Some(Undo::Open(open)),
                            Ok(false) => {
                                let cancel = cancel.clone();
                                cx.background_executor()
                                    .spawn(async move {
                                        let saved = open.save.bytes.lock().unwrap().clone();
                                        open.disk
                                            .restore(
                                                open.after.as_ref(),
                                                saved.as_deref(),
                                                &WriteOptions::default(),
                                                &cancel,
                                            )
                                            .err()
                                            .map(|_| Undo::Open(open))
                                    })
                                    .await
                            }
                        }
                    }
                    Undo::Disk(mut disk) => {
                        if this
                            .update(cx, |wb, _| {
                                wb.root != root || wb.path_has_unpersisted_edits(&disk.path)
                            })
                            .unwrap_or(true)
                        {
                            Some(Undo::Disk(disk))
                        } else {
                            let cancel = cancel.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    disk.restore(&WriteOptions::default(), &cancel)
                                        .err()
                                        .map(|_| Undo::Disk(disk))
                                })
                                .await
                        }
                    }
                };
                if let Some(entry) = result {
                    report.failed.push(path.clone());
                    retained.push((path, entry));
                } else {
                    succeeded += 1;
                }
            }
            report.undone = succeeded != 0;
            let _ = this.update(cx, |wb, cx| {
                wb.replacement.running = false;
                wb.replacement.undo = retained;
                if report.undone {
                    wb.replace_feedback("search.replace.undone", Reason::Receipt, &[]);
                }
                let can_undo = !wb.replacement.undo.is_empty();
                wb.search.update(cx, |view, cx| {
                    if report.undone {
                        view.search_now(cx);
                    }
                    view.finish_replacement(u64::MAX, report, can_undo, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// true 由原编辑会话撤销，false 表示已关闭该会话，由独立记录接手。
    fn try_undo_open(
        &mut self,
        path: &WorkspacePath,
        open: &OpenUndo,
        cx: &mut Context<Self>,
    ) -> Result<bool, Failure> {
        let edited = {
            let mut saves = self.editing.saves.borrow_mut();
            let Some(file) = saves.file_mut(open.document) else {
                return Ok(false);
            };
            if file.path() != Some(open.disk.path.as_path()) {
                return Err(Failure::Changed);
            }
            let session = file.session();
            if !session.buffer().read_only().is_empty() {
                return Err(Failure::Skipped);
            }
            if session.history_marker() != open.marker || session.buffer().version() != open.version
            {
                // 同一路径重开后，文档服务可以复用 ID，但编辑历史是新的。干净会话可由磁盘记录核对。
                return if file.is_dirty() {
                    Err(Failure::Changed)
                } else {
                    Ok(false)
                };
            }
            let before = file.snapshot();
            let edits = file.session_mut().undo()?;
            if edits.is_empty() {
                return Err(Failure::Changed);
            }
            replacement_notice(before, file.snapshot(), edits.into())
        };
        self.sync_replacement_edit(path, open.document, edited, cx);
        Ok(true)
    }

    fn replace_receipt(&mut self, report: &Report) {
        if !report.applied.is_empty() {
            let matches = report.applied.values().map(Vec::len).sum::<usize>();
            self.replace_feedback(
                "search.replace.applied",
                Reason::Receipt,
                &[
                    ("files", report.applied.len().to_string()),
                    ("matches", matches.to_string()),
                ],
            );
        } else if !report.skipped.is_empty() {
            self.replace_feedback(
                "search.replace.skipped",
                Reason::Receipt,
                &[("files", report.skipped.len().to_string())],
            );
        }
    }

    fn replace_write_notice(&mut self, key: &str, files: &[WorkspacePath]) {
        if !files.is_empty() {
            let paths = files
                .iter()
                .map(WorkspacePath::as_str)
                .collect::<Vec<_>>()
                .join("、");
            self.replace_feedback(key, Reason::Global(Severity::Error), &[("paths", paths)]);
        }
    }

    fn replace_feedback(&mut self, key: &str, reason: Reason, args: &[(&str, String)]) {
        let _ = self.shell.feedback.show(Feedback {
            key: Arc::from(key),
            level: crate::shell::feedback::level_for(&reason),
            message: Message {
                key: Arc::from(key),
                args: args
                    .iter()
                    .map(|(k, v)| (Arc::from(*k), Arc::from(v.as_str())))
                    .collect(),
            },
            actions: Arc::from([]),
        });
    }
}

fn replacement_notice(
    before: Arc<dyn TextSource>,
    after: Arc<dyn TextSource>,
    edits: Arc<[AppliedEdit]>,
) -> TextEdited {
    let spans = edits.iter().flat_map(|applied| {
        applied.input_edits.iter().map(|edit| {
            (
                edit.start_byte.0 as i64,
                edit.old_end_byte.0 as i64,
                edit.new_end_byte.0 as i64,
            )
        })
    });
    let combined = crate::code_view::edit::coalesce_spans(spans, before.version());
    TextEdited {
        before,
        after,
        edits,
        combined,
    }
}
