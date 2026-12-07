//! Disk work for R66 runs outside the window thread.
use std::{fs::File, path::PathBuf, sync::Arc};

use rove_base::{ByteOffset, Error, Result, Span, Version};
use rove_buffer::{
    open_follow_file,
    save::{
        tail::{
            extend_disk_hash, AppendMetrics, DecodedAppend, LineEndingCounts, ReadChange,
            TailFingerprint,
        },
        DiskStamp,
    },
    Document, LoadOptions, MappedText, OpenedFile, Reload, SizePolicy,
};
use rove_config::Settings;

use super::tail_state::ReloadRequest;

pub(super) struct OrdinaryBaseline {
    stamp: DiskStamp,
    fingerprint: TailFingerprint,
    endings: Option<LineEndingCounts>,
    may_end_in_partial_character: bool,
    verified_partial: Option<TailFingerprint>,
}

#[derive(Clone, Default)]
pub(super) struct PathWatch {
    initialized: bool,
    pub accepted: Option<u64>,
    pub has_baseline: bool,
    #[cfg(windows)]
    handle: Option<Arc<rove_buffer::save::tail::TailSizeWatch>>,
}

impl PathWatch {
    fn initialize(&mut self, path: &std::path::Path) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        #[cfg(windows)]
        {
            match rove_buffer::save::tail::TailSizeWatch::start(path) {
                Ok(watch) => self.handle = Some(Arc::new(watch)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // A replaced directory may be missing until the next poll.
                    self.initialized = false;
                }
                Err(_) => {}
            }
        }
        #[cfg(not(windows))]
        let _ = path;
    }

    #[cfg(windows)]
    fn synchronize_baseline(
        &mut self,
        path: &std::path::Path,
        generation: Option<u64>,
        change: &Change,
    ) -> Result<()> {
        let (Some(watch), Some(generation)) = (&self.handle, generation) else {
            return Ok(());
        };
        if matches!(change, Change::Unchanged | Change::Missing) {
            return Ok(());
        }
        if !watch.still_watches_parent(path).unwrap_or(false) {
            // Validation at publication will reject this result. Re-arm the new
            // directory, then read a full baseline under the new monitor.
            *self = Self::default();
            return Ok(());
        }
        let length = match change {
            Change::Disk(stamp, _) => stamp.len,
            Change::Reopened(opened) => match opened.text.mapped() {
                Some(mapped) => mapped.raw_byte_len(),
                None => path.metadata()?.len(),
            },
            _ => return Ok(()),
        };
        // A false result means the watcher raced the read; the caller checks the
        // observed generation again when it is about to publish the snapshot.
        watch.accept_baseline(path, generation, length)?;
        Ok(())
    }

    pub fn generation(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            self.handle
                .as_ref()
                .filter(|watch| watch.is_live())
                .map(|watch| watch.generation())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}

pub(super) struct ReadJob {
    pub document: Arc<Document>,
    pub path: PathBuf,
    pub settings: Arc<dyn Settings>,
    pub policy: SizePolicy,
    pub request: ReloadRequest,
    pub watch: PathWatch,
    pub mapped: Option<Arc<MappedText>>,
    pub ordinary: Option<OrdinaryBaseline>,
    pub saved: Option<DiskStamp>,
    pub clean: bool,
    /// Only a clean session with an independently decodable suffix can consume a suffix as an external edit.
    pub can_append: bool,
}

pub(super) enum Change {
    Unchanged,
    Missing,
    MappedAppend(Arc<MappedText>),
    Reopened(OpenedFile),
    Disk(DiskStamp, Vec<u8>),
    OrdinaryAppend {
        base: DiskStamp,
        next: DiskStamp,
        suffixed: DecodedAppend,
        endings: LineEndingCounts,
    },
}

pub(super) struct ReadResult {
    pub metrics: AppendMetrics,
    pub origin: Version,
    pub storage_ready: bool,
    pub watch: PathWatch,
    pub generation: Option<u64>,
    pub baseline: Option<OrdinaryBaseline>,
    pub change: Result<Change>,
}

pub(super) fn read(mut job: ReadJob) -> ReadResult {
    job.watch.initialize(&job.path);
    let generation = job.watch.generation();
    if !job.watch.has_baseline || job.watch.accepted != generation {
        job.request = ReloadRequest::ReopenPath;
    }
    let storage_ready = job.mapped.as_ref().is_none_or(|mapped| {
        let was_mapped = mapped.is_memory_mapped();
        let ready = mapped.enable_shared_reads();
        if was_mapped && ready {
            mapped.warm_tail();
        }
        ready
    });
    let mut metrics = AppendMetrics::default();
    let changes = if storage_ready {
        let result = apply(&mut job, &mut metrics);
        #[cfg(windows)]
        let result = result.and_then(|change| {
            job.watch
                .synchronize_baseline(&job.path, generation, &change)?;
            Ok(change)
        });
        result
    } else {
        Ok(Change::Unchanged)
    };
    let change = match changes {
        Err(Error::Io {
            kind: std::io::ErrorKind::NotFound,
            ..
        }) => Ok(Change::Missing),
        other => other,
    };
    ReadResult {
        metrics,
        origin: job.document.text.version(),
        storage_ready,
        watch: job.watch,
        generation,
        baseline: job.ordinary,
        change,
    }
}

fn apply(job: &mut ReadJob, metrics: &mut AppendMetrics) -> Result<Change> {
    let force = job.request == ReloadRequest::ReopenPath;
    if let Some(mapped) = job.mapped.as_ref() {
        if !force {
            match mapped.reload_append_measured(job.request == ReloadRequest::PollPath, metrics)? {
                Some(Reload::Unchanged) => return Ok(Change::Unchanged),
                Some(Reload::Appended(next)) => {
                    next.wait_complete(std::time::Duration::from_millis(50));
                    next.warm_tail();
                    return Ok(Change::MappedAppend(next));
                }
                // Reopen through the regular detector to read the new file's encoding and BOM.
                Some(Reload::Replaced(_)) | None => {}
            }
        }
        return opened(job, metrics);
    }

    let mut file = File::open(&job.path)?;
    let metadata = file.metadata()?;
    if metadata.len() >= job.policy.huge_bytes && job.clean {
        return opened(job, metrics);
    }
    if force {
        job.ordinary = None;
        let change = ordinary_full(job, metrics)?;
        if let Change::Disk(stamp, _) = &change {
            if job.saved.as_ref() == Some(stamp) && stamp.same_metadata(&metadata) {
                job.ordinary = capture_ordinary_baseline(job, &mut file, stamp)?;
            }
        }
        return Ok(change);
    }
    let Some(saved) = job.saved.as_ref() else {
        return Ok(Change::Unchanged);
    };
    if !job.can_append {
        if job.request == ReloadRequest::PollPath
            && job.ordinary.as_ref().is_some_and(|current| {
                current.stamp.same_metadata(&metadata)
                    && current
                        .fingerprint
                        .is_replaced(&file)
                        .is_ok_and(|changed| !changed)
            })
        {
            return Ok(Change::Unchanged);
        }
        if job.ordinary.is_none() && saved.same_metadata(&metadata) {
            job.ordinary = Some(OrdinaryBaseline {
                stamp: saved.clone(),
                fingerprint: TailFingerprint::capture(&mut file)?,
                endings: None,
                may_end_in_partial_character: false,
                verified_partial: None,
            });
            if job.request == ReloadRequest::PollPath {
                return Ok(Change::Unchanged);
            }
        }
        let change = ordinary_full(job, metrics)?;
        if let Change::Disk(stamp, _) = &change {
            if stamp.same_metadata(&file.metadata()?) {
                job.ordinary = Some(OrdinaryBaseline {
                    stamp: stamp.clone(),
                    fingerprint: TailFingerprint::capture(&mut file)?,
                    endings: None,
                    may_end_in_partial_character: false,
                    verified_partial: None,
                });
            }
        }
        return Ok(change);
    }
    if job
        .ordinary
        .as_ref()
        .is_none_or(|current| current.stamp != *saved || current.endings.is_none())
    {
        if !saved.same_metadata(&metadata) {
            return ordinary_full(job, metrics);
        }
        job.ordinary = capture_ordinary_baseline(job, &mut file, saved)?;
        if job.ordinary.is_none() {
            return ordinary_full(job, metrics);
        }
    }
    let current = job.ordinary.as_mut().unwrap();
    match current.fingerprint.read_change(
        &mut file,
        false,
        job.policy.huge_bytes.saturating_sub(1),
    )? {
        ReadChange::Unchanged => Ok(Change::Unchanged),
        ReadChange::Replaced => {
            job.ordinary = None;
            ordinary_full(job, metrics)
        }
        ReadChange::Appended { bytes, next } => {
            if job.request == ReloadRequest::PollPath
                && current.verified_partial.as_ref() == Some(&next)
            {
                return Ok(Change::Unchanged);
            }
            if current.may_end_in_partial_character {
                job.ordinary = None;
                return ordinary_full(job, metrics);
            }
            let started = std::time::Instant::now();
            let matches = current
                .fingerprint
                .matches_prefix(&mut file, current.stamp.hash);
            metrics.verified_prefix_time += started.elapsed();
            let matches = matches?;
            metrics.verified_prefix_bytes += current.stamp.len;
            if !matches {
                job.ordinary = None;
                return ordinary_full(job, metrics);
            }
            metrics.decoder_input_bytes += bytes.len() as u64;
            let Some(suffix) = DecodedAppend::decode(&job.document.metadata.encoding, &bytes)
            else {
                job.ordinary = None;
                return ordinary_full(job, metrics);
            };
            metrics.decoded_utf8_bytes += suffix.text.len() as u64;
            if suffix.raw_len == 0 {
                current.verified_partial = Some(next);
                return Ok(Change::Unchanged);
            }
            let next = next.before_incomplete_suffix(&mut file, bytes.len() - suffix.raw_len)?;
            let stamp = next.disk_stamp(extend_disk_hash(
                current.stamp.hash,
                &bytes[..suffix.raw_len],
            ));
            let mut endings = current.endings.unwrap();
            endings.add(&suffix.text);
            let change = Change::OrdinaryAppend {
                base: current.stamp.clone(),
                next: stamp.clone(),
                suffixed: suffix,
                endings,
            };
            *current = OrdinaryBaseline {
                stamp,
                fingerprint: next,
                endings: Some(endings),
                may_end_in_partial_character: false,
                verified_partial: None,
            };
            Ok(change)
        }
    }
}

fn capture_ordinary_baseline(
    job: &ReadJob,
    file: &mut File,
    saved: &DiskStamp,
) -> Result<Option<OrdinaryBaseline>> {
    let fingerprint = TailFingerprint::capture(file)?;
    if fingerprint.disk_stamp(saved.hash) != *saved {
        return Ok(None);
    }
    let mut endings = LineEndingCounts::default();
    let mut may_end_in_partial_character = false;
    if job.can_append {
        let text = job.document.text.as_ref();
        text.visit_chunks(
            Span::new(ByteOffset(0), ByteOffset(text.byte_len()))?,
            &mut |chunk| {
                endings.add(chunk);
                if !chunk.is_empty() {
                    may_end_in_partial_character = chunk.ends_with('\u{fffd}');
                }
            },
        )?;
    }
    Ok(Some(OrdinaryBaseline {
        stamp: saved.clone(),
        fingerprint,
        endings: job.can_append.then_some(endings),
        may_end_in_partial_character,
        verified_partial: None,
    }))
}

fn opened(job: &ReadJob, metrics: &mut AppendMetrics) -> Result<Change> {
    metrics.full_read_attempts += 1;
    let mut options = LoadOptions::new(&job.document.metadata.language, job.settings.as_ref());
    options.read_only = job
        .document
        .metadata
        .read_only
        .iter()
        .filter(|reason| !matches!(reason, rove_buffer::ReadOnlyReason::HugeFile))
        .cloned()
        .collect();
    let opened = open_follow_file(&job.path, &options, job.policy)?;
    if let Some(mapped) = opened.text.mapped() {
        mapped.warm_tail();
    }
    Ok(Change::Reopened(opened))
}

fn ordinary_full(job: &ReadJob, metrics: &mut AppendMetrics) -> Result<Change> {
    metrics.full_read_attempts += 1;
    let Some((stamp, bytes)) = DiskStamp::read(&job.path)? else {
        return Ok(Change::Missing);
    };
    Ok(Change::Disk(stamp, bytes))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    #[test]
    fn ordinary_idle_poll_skips_verified_partial_character_until_another_write() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("partial.log");
        let mut raw = vec![0xff, 0xfe];
        raw.extend(
            "旧行\n"
                .repeat(8192)
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        std::fs::write(&path, &raw).unwrap();
        let settings = Arc::new(rove_config::DefaultSettings(
            crate::app_settings::registry().unwrap(),
        ));
        let policy = SizePolicy::default();
        let opened = rove_buffer::open_file(
            &path,
            &LoadOptions::new("plaintext", settings.as_ref()),
            policy,
        )
        .unwrap();
        let saved = DiskStamp::read(&path).unwrap().unwrap().0;
        let mut job = ReadJob {
            document: Arc::new(Document {
                id: rove_base::DocumentId(1),
                resource: rove_base::Resource::Workspace(
                    rove_base::WorkspacePath::new("partial.log").unwrap(),
                ),
                metadata: opened.metadata,
                text: opened.text.source(),
            }),
            path: path.clone(),
            settings,
            policy,
            request: ReloadRequest::PollPath,
            watch: PathWatch::default(),
            mapped: None,
            ordinary: None,
            saved: Some(saved),
            clean: true,
            can_append: true,
        };
        assert!(matches!(
            apply(&mut job, &mut AppendMetrics::default()).unwrap(),
            Change::Unchanged
        ));
        let mut writer = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        writer.write_all(&[65]).unwrap();
        let mut first = AppendMetrics::default();
        assert!(matches!(
            apply(&mut job, &mut first).unwrap(),
            Change::Unchanged
        ));
        assert_eq!(first.verified_prefix_bytes, raw.len() as u64);
        let mut idle = AppendMetrics::default();
        assert!(matches!(
            apply(&mut job, &mut idle).unwrap(),
            Change::Unchanged
        ));
        assert_eq!(idle, AppendMetrics::default());
        job.request = ReloadRequest::CheckAppend;
        let mut notified = AppendMetrics::default();
        assert!(matches!(
            apply(&mut job, &mut notified).unwrap(),
            Change::Unchanged
        ));
        assert_eq!(notified.verified_prefix_bytes, raw.len() as u64);
        writer.write_all(&[0]).unwrap();
        let Change::OrdinaryAppend { suffixed, .. } =
            apply(&mut job, &mut AppendMetrics::default()).unwrap()
        else {
            panic!("expected the completed UTF-16 character");
        };
        assert_eq!(suffixed.text, "A");
    }

    #[test]
    fn replaced_parent_is_rearmed_before_its_next_tail_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let parent = folder.path().join("Logs");
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("Editor.log");
        std::fs::write(&path, vec![b'a'; 8_192]).unwrap();
        let mut watch = PathWatch::default();
        watch.initialize(&path);
        let Some(before) = watch.generation() else {
            eprintln!("已跳过：扩展文件尺寸通知不可用");
            return;
        };
        let settings = rove_config::DefaultSettings(crate::app_settings::registry().unwrap());
        let old_reader = rove_buffer::open_file(
            &path,
            &LoadOptions::new("plaintext", &settings),
            SizePolicy {
                huge_bytes: 1,
                optimize: true,
            },
        )
        .unwrap();
        let old_snapshot = old_reader.text.mapped().unwrap();
        assert!(old_snapshot.enable_shared_reads());
        std::fs::rename(&parent, folder.path().join("Logs-archive")).unwrap();
        std::fs::create_dir(&parent).unwrap();
        let new_contents = vec![b'b'; 16_384];
        std::fs::write(&path, &new_contents).unwrap();
        let range = Span::new(ByteOffset(0), ByteOffset(1)).unwrap();
        let mut read_replacement_through_old_snapshot = false;
        assert!(
            rove_buffer::TextSource::visit_chunks(&**old_snapshot, range, &mut |_| {
                read_replacement_through_old_snapshot = true;
            })
            .is_err()
        );
        assert!(!read_replacement_through_old_snapshot);
        let (stamp, body) = DiskStamp::read(&path).unwrap().unwrap();
        watch
            .synchronize_baseline(&path, Some(before), &Change::Disk(stamp, body))
            .unwrap();
        assert!(watch.generation().is_none());
        assert!(!watch.has_baseline);
        watch.initialize(&path);
        let current = watch.generation().expect("monitor of the new parent");
        let (stamp, body) = DiskStamp::read(&path).unwrap().unwrap();
        watch
            .synchronize_baseline(&path, Some(current), &Change::Disk(stamp, body))
            .unwrap();
        assert_eq!(watch.generation(), Some(current));

        let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.set_len(0).unwrap();
        writer.write_all(&[b'c'; 20_480]).unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        let deadline = Instant::now() + Duration::from_secs(5);
        while watch.generation() == Some(current) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(watch.generation().is_some_and(|value| value > current));
        drop(old_reader);
    }
}
