//! Local Unity metadata lookup (#433). Uses the workspace snapshot, not the
//! Explorer's visibility filter. An index belongs to exactly one Folder.
use crate::{path::identity_key, FileEvent, FileEvents, Folder, Workspace};
use rove_base::{Cancellation, Error, Result, Subscription, Version, WorkspacePath};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError},
        Arc, Mutex, Weak,
    },
    time::Duration,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Missing,
    Ambiguous,
    Found(WorkspacePath),
}

#[derive(Default)]
struct Table {
    revision: Option<Version>,
    by_path: BTreeMap<String, (u128, WorkspacePath)>,
    by_guid: HashMap<u128, BTreeSet<WorkspacePath>>,
}

pub struct GuidIndex {
    folder: Weak<Folder>,
    table: Arc<Mutex<Table>>,
    cancel: Cancellation,
    _subscription: Subscription,
}

impl Drop for GuidIndex {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl GuidIndex {
    /// No disk IO on the caller. The subscription only enqueues immutable
    /// batches. Overflow or missing revisions force a fresh snapshot.
    pub fn start(folder: &Arc<Folder>, parent: &Cancellation) -> Result<Self> {
        parent.check()?;
        let cancel = parent.child();
        let table = Arc::new(Mutex::new(Table::default()));
        let (tx, rx) = mpsc::sync_channel(64);
        let subscription = folder.changes().subscribe(Arc::new(move |event| {
            let _ = tx.try_send(event);
        }));
        let index = Self {
            folder: Arc::downgrade(folder),
            table: table.clone(),
            cancel: cancel.clone(),
            _subscription: subscription,
        };
        let weak = index.folder.clone();
        std::thread::Builder::new()
            .name("rove-unity-guid".into())
            .spawn(move || {
                run(weak, table, rx, cancel);
            })?;
        Ok(index)
    }

    /// Never blocks on metadata reads. NotReady is distinct from a definitive miss.
    pub fn lookup(&self, folder: &Arc<Folder>, guid: &str) -> Result<Lookup> {
        let id = parse_guid(guid).ok_or(Error::InvalidInput)?;
        self.with_current(folder, |table| match table.by_guid.get(&id) {
            None => Lookup::Missing,
            Some(paths) if paths.len() == 1 => Lookup::Found(paths.first().unwrap().clone()),
            Some(_) => Lookup::Ambiguous,
        })
    }

    /// Count includes ambiguous paths, excluding orphans and invalid metadata.
    pub fn indexed_paths(&self, folder: &Arc<Folder>) -> Result<usize> {
        self.with_current(folder, |t| t.by_path.len())
    }

    fn with_current<T>(&self, folder: &Arc<Folder>, read: impl FnOnce(&Table) -> T) -> Result<T> {
        self.cancel.check()?;
        if !self.folder.ptr_eq(&Arc::downgrade(folder)) {
            return Err(Error::NotReady);
        }
        let t = self.table.try_lock().map_err(|_| Error::NotReady)?;
        let result = read(&t);
        if t.revision != Some(folder.revision()) {
            return Err(Error::NotReady);
        }
        Ok(result)
    }
}

fn run(
    weak: Weak<Folder>,
    table: Arc<Mutex<Table>>,
    rx: Receiver<FileEvents>,
    cancel: Cancellation,
) {
    let mut next = None;
    while cancel.check().is_ok() {
        {
            let Some(folder) = weak.upgrade() else { break };
            let revision = folder.revision();
            let Ok(mut t) = table.lock() else { break };
            if t.revision != Some(revision) && folder.files(0..0).is_ok_and(|p| p.complete) {
                let old = t.revision.take();
                // Only one contiguous batch can be applied against this snapshot.
                // A dropped, out-of-order or coalesced update requires a rebuild.
                let batch = next.take().filter(|b: &FileEvents| {
                    b.revision == revision && old.is_some_and(|v| v.0.wrapping_add(1) == revision.0)
                });
                let incremental = match batch {
                    Some(b) => t.apply(&folder, &b, &cancel),
                    None => Ok(false),
                };
                let done = match incremental {
                    Ok(true) => Ok(()),
                    Ok(false) => t.rebuild(&folder, &cancel),
                    Err(e) => Err(e),
                };
                if done.is_ok() && folder.revision() == revision && cancel.check().is_ok() {
                    t.revision = Some(revision);
                }
            }
        }
        next = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(b) => Some(b),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
    }
}

fn parse_guid(text: &str) -> Option<u128> {
    if text.len() != 32 || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(text, 16).ok().filter(|id| *id != 0)
}

fn asset_path(meta: &WorkspacePath) -> Option<WorkspacePath> {
    let (name, ext) = meta.as_str().rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("meta") {
        return None;
    }
    WorkspacePath::new(name).ok()
}

fn read_guid(folder: &Folder, path: &WorkspacePath) -> Option<u128> {
    // Unity writes its own GUID in the header. Nested importer keys can
    // reference entirely different assets. Never scan binary importer payloads.
    let absolute = folder.absolute(path);
    let metadata = std::fs::symlink_metadata(&absolute).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(absolute).ok()?;
    let mut buf = [0; 4096];
    let n = file.read(&mut buf).ok()?;
    let mut data = &buf[..n];
    if n == buf.len() {
        data = &data[..data.iter().rposition(|&b| b == b'\n')?];
    }
    let header = std::str::from_utf8(data)
        .ok()?
        .trim_start_matches('\u{feff}');
    let mut fields = header.lines().filter_map(|s| s.strip_prefix("guid:"));
    let guid = parse_guid(fields.next()?.trim())?;
    if fields.next().is_some() {
        None
    } else {
        Some(guid)
    }
}

impl Table {
    fn rebuild(&mut self, folder: &Folder, cancel: &Cancellation) -> Result<()> {
        // Keep memory bounded even for vendor trees. Cap parallel opens; the
        // foreground editor and the ordinary workspace scanner share this disk.
        const PAGE: usize = 8192;
        *self = Self::default();
        let mut start = 0;
        loop {
            cancel.check()?;
            let page = folder.files(start..start + PAGE)?;
            if !page.complete {
                return Err(Error::NotReady);
            }
            let entries = &page.items;
            let workers = entries.len().div_ceil(512).clamp(1, 4);
            let read = |lane| -> Result<Vec<_>> {
                let mut paths = Vec::new();
                for entry in entries.iter().skip(lane).step_by(workers) {
                    cancel.check()?;
                    if let Some(asset) = asset_path(&entry.path) {
                        if folder.rules(&asset).is_ok_and(|r| !r.excluded) {
                            // Every metadata path on this page already passed
                            // the workspace scanner's exclusion rules.
                            if let Some(id) = read_guid(folder, &entry.path) {
                                paths.push((asset, id));
                            }
                        }
                    }
                }
                Ok(paths)
            };
            std::thread::scope(|scope| -> Result<()> {
                let mut handles = Vec::new();
                for lane in 1..workers {
                    handles.push(
                        std::thread::Builder::new()
                            .name("rove-guid-page".into())
                            .spawn_scoped(scope, move || read(lane))?,
                    );
                }
                for (asset, id) in read(0)? {
                    self.insert(asset, id);
                }
                for handle in handles {
                    for (asset, id) in handle.join().map_err(|_| Error::NotReady)?? {
                        self.insert(asset, id);
                    }
                }
                Ok(())
            })?;
            if entries.len() < PAGE {
                break;
            }
            start += PAGE;
        }
        Ok(())
    }

    fn insert(&mut self, asset: WorkspacePath, id: u128) {
        self.by_guid.entry(id).or_default().insert(asset.clone());
        self.by_path
            .insert(identity_key(asset.as_str()), (id, asset));
    }

    fn apply(
        &mut self,
        folder: &Folder,
        batch: &FileEvents,
        cancel: &Cancellation,
    ) -> Result<bool> {
        for e in batch.events.iter() {
            cancel.check()?;
            let paths = match e {
                FileEvent::RescanRequired => return Ok(false),
                FileEvent::Renamed { from, to } => [Some(from), Some(to)],
                FileEvent::Changed(p) | FileEvent::Created(p) | FileEvent::Removed(p) => {
                    [Some(p), None]
                }
            };
            for path in paths.into_iter().flatten() {
                let prefix = format!("{}/", identity_key(path.as_str()));
                if self
                    .by_path
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(k, _)| k.starts_with(&prefix))
                    || folder.children(Some(path), 0..0).is_ok()
                {
                    return Ok(false);
                }
                if let Some(asset) = asset_path(path) {
                    self.refresh(folder, asset, path);
                } else {
                    let meta = WorkspacePath::new(&format!("{}.meta", path.as_str()))?;
                    self.refresh(folder, path.clone(), &meta);
                }
            }
        }
        Ok(true)
    }

    fn refresh(&mut self, folder: &Folder, asset: WorkspacePath, meta: &WorkspacePath) {
        let key = identity_key(asset.as_str());
        if let Some((old, path)) = self.by_path.remove(&key) {
            if let Some(paths) = self.by_guid.get_mut(&old) {
                paths.remove(&path);
                if paths.is_empty() {
                    self.by_guid.remove(&old);
                }
            }
        }
        if !folder.rules(meta).is_ok_and(|r| !r.excluded)
            || !folder.rules(&asset).is_ok_and(|r| !r.excluded)
        {
            return;
        }
        if let Some(id) = read_guid(folder, meta) {
            self.insert(asset, id);
        }
    }
}
