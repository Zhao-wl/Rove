use super::{
    model::{Availability, Basket, Entry, LineRange},
    tracking::Anchor,
};
use crate::shell::layout::workspace_key;
use rove_base::WorkspacePath;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SCHEMA: u64 = 1;
pub const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct BasketStore {
    path: Option<PathBuf>,
}

impl BasketStore {
    pub fn for_workspace(workspace: &Path) -> Self {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(|directory| PathBuf::from(directory).join("Rove").join("state"));
        Self::with_base(base, workspace)
    }

    pub(crate) fn with_base(base: Option<PathBuf>, workspace: &Path) -> Self {
        Self {
            path: base
                .map(|directory| directory.join(workspace_key(workspace)).join("basket.json")),
        }
    }

    pub(crate) fn state_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn load(&self) -> Basket {
        self.read().unwrap_or_default()
    }

    fn read(&self) -> Option<Basket> {
        let file = File::open(self.path.as_ref()?).ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return None;
        }
        let json = serde_json::from_slice(&bytes).ok()?;
        from_json(&json)
    }

    pub fn save(&self, basket: &Basket) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&to_json(basket))?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "basket state exceeds size limit",
            ));
        }
        let directory = path
            .parent()
            .expect("basket state lives below a workspace directory");
        std::fs::create_dir_all(directory)?;
        let mut pending = tempfile::NamedTempFile::new_in(directory)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        #[cfg(windows)]
        persist_with_retry(pending, path, std::thread::sleep)?;
        #[cfg(not(windows))]
        pending.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(windows)]
#[derive(PartialEq)]
struct RetryTarget {
    volume: u64,
    id: [u8; 16],
    modified: std::time::SystemTime,
    bytes: Vec<u8>,
}

#[cfg(windows)]
impl RetryTarget {
    fn read(path: &Path) -> io::Result<Self> {
        use std::os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        };
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{
                FileIdInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
            },
        };
        let file = File::options()
            .read(true)
            .share_mode(1 | 2 | 4)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || metadata.len() > MAX_STATE_BYTES
        {
            return Err(io::Error::other(
                "cannot identify bounded regular basket file",
            ));
        }
        let modified = metadata.modified()?;
        let mut id = FILE_ID_INFO::default();
        // SAFETY: file owns this handle; id is a live buffer of the supplied size.
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileIdInfo,
                (&mut id as *mut FILE_ID_INFO).cast(),
                std::mem::size_of_val(&id) as u32,
            )
        }
        .map_err(io::Error::other)?;
        if id.FileId.Identifier == [0; 16] {
            return Err(io::Error::other("basket file identity unavailable"));
        }
        let mut bytes = vec![0; metadata.len() as usize];
        let mut reader = &file;
        reader.read_exact(&mut bytes)?;
        if reader.read(&mut [0])? != 0 || file.metadata()?.modified()? != modified {
            return Err(io::Error::other("basket changed while reading"));
        }
        Ok(Self {
            volume: id.VolumeSerialNumber,
            id: id.FileId.Identifier,
            modified,
            bytes,
        })
    }
}

#[cfg(windows)]
fn acquire_publication_lock(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

    File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(path.with_extension("publish.lock"))
}

#[cfg(windows)]
fn observe_retry_target(path: &Path) -> io::Result<Option<RetryTarget>> {
    match RetryTarget::read(path) {
        Ok(target) => Ok(Some(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn persist_with_retry(
    mut pending: tempfile::NamedTempFile,
    path: &Path,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    // A destination handle can prevent MoveFileExW even with delete sharing.
    // Observe before the first lock attempt. The writer holding the lock can
    // publish between our failed acquisition and the start of backoff.
    let original = observe_retry_target(path);
    let mut first_error = None;
    // Both lock acquisition and replacement share the synchronous close budget.
    let mut delays_ms = [10, 20, 40, 80].into_iter();
    loop {
        let (error, guard) = match acquire_publication_lock(path) {
            Ok(guard) => {
                if let Some(previous_error) = first_error {
                    let unchanged = original.as_ref().is_ok_and(|expected| {
                        observe_retry_target(path).is_ok_and(|current| &current == expected)
                    });
                    if !unchanged {
                        return Err(io::Error::from_raw_os_error(previous_error));
                    }
                }
                match pending.persist(path) {
                    Ok(_) => return Ok(()),
                    Err(error) if matches!(error.error.raw_os_error(), Some(5 | 32 | 33)) => {
                        pending = error.file;
                        (error.error, Some(guard))
                    }
                    Err(error) => return Err(error.error),
                }
            }
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33 | 80 | 183)) => {
                (error, None)
            }
            Err(error) => return Err(error),
        };
        let Some(delay) = delays_ms.next() else {
            return Err(error);
        };
        if first_error.is_none() {
            if original.is_err() {
                return Err(error);
            }
            first_error = error.raw_os_error();
        }
        drop(guard);
        wait(std::time::Duration::from_millis(delay));
    }
}

pub fn to_json(basket: &Basket) -> Value {
    let entries: Vec<_> = basket
        .items()
        .iter()
        .map(|entry| {
            let status = match entry.availability {
                Availability::Current => "current",
                Availability::Stale => "stale",
                Availability::Missing => "missing",
            };
            let anchor = entry.anchor.map(|anchor| {
                json!({
                    "fileLines": anchor.file_lines,
                    "selected": anchor.selected,
                    "first": anchor.first,
                    "last": anchor.last,
                    "previous": anchor.previous,
                    "following": anchor.following,
                    "interior": anchor.interior,
                })
            });
            json!({
                "id": entry.id(),
                "path": entry.path.as_str(),
                "first": entry.lines.first(),
                "last": entry.lines.last(),
                "symbol": entry.symbol,
                "note": entry.note,
                "status": status,
                "anchor": anchor,
            })
        })
        .collect();
    json!({ "version": SCHEMA, "introduction": basket.introduction, "entries": entries })
}

pub fn from_json(value: &Value) -> Option<Basket> {
    if value.get("version")?.as_u64()? != SCHEMA {
        return None;
    }
    let introduction = value.get("introduction")?.as_str()?.to_owned();
    let entries = value
        .get("entries")?
        .as_array()?
        .iter()
        .map(parse_entry)
        .collect::<Option<Vec<_>>>()?;
    Basket::restore(introduction, entries)
}

fn parse_entry(value: &Value) -> Option<Entry> {
    let path = WorkspacePath::new(value.get("path")?.as_str()?).ok()?;
    let lines = LineRange::new(value.get("first")?.as_u64()?, value.get("last")?.as_u64()?)?;
    let symbol = match value.get("symbol")? {
        Value::Null => None,
        value => Some(value.as_str()?.to_owned()),
    };
    let availability = match value.get("status")?.as_str()? {
        "current" => Availability::Current,
        "stale" => Availability::Stale,
        "missing" => Availability::Missing,
        _ => return None,
    };
    let anchor = match value.get("anchor")? {
        Value::Null => None,
        value => Some(parse_anchor(value)?),
    };
    Some(Entry {
        id: value.get("id")?.as_u64()?,
        path,
        lines,
        symbol,
        note: value.get("note")?.as_str()?.to_owned(),
        availability,
        anchor,
    })
}

fn optional_hash(value: &Value) -> Option<Option<u64>> {
    match value {
        Value::Null => Some(None),
        value => Some(Some(value.as_u64()?)),
    }
}

fn parse_anchor(value: &Value) -> Option<Anchor> {
    let interior = match value.get("interior") {
        None | Some(Value::Null) => None,
        Some(value) => Some(serde_json::from_value(value.clone()).ok()?),
    };
    Some(Anchor {
        file_lines: usize::try_from(value.get("fileLines")?.as_u64()?).ok()?,
        selected: value.get("selected")?.as_u64()?,
        first: value.get("first")?.as_u64()?,
        last: value.get("last")?.as_u64()?,
        previous: optional_hash(value.get("previous")?)?,
        following: optional_hash(value.get("following")?)?,
        interior,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn lock_against_replacement(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;

        // FILE_SHARE_READ permits observing the old contents but denies delete/rename.
        File::options().read(true).share_mode(1).open(path).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn persists_the_same_staged_file_after_a_short_read_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("basket.json");
        std::fs::write(&path, b"old").unwrap();
        let mut reader = Some(lock_against_replacement(&path));
        let mut pending = tempfile::NamedTempFile::new_in(temp.path()).unwrap();
        pending.write_all(b"new").unwrap();
        pending.as_file().sync_all().unwrap();
        let staged = pending.path().to_owned();

        persist_with_retry(pending, &path, |_| {
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
            assert!(staged.is_file());
            drop(reader.take().expect("release the lock once"));
        })
        .unwrap();
        assert!(reader.is_none());
        assert!(!staged.exists());
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[cfg(windows)]
    fn staged(path: &Path, data: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        file.write_all(data).unwrap();
        file.as_file().sync_all().unwrap();
        file
    }

    #[cfg(windows)]
    #[test]
    fn publishes_first_snapshot_after_a_short_publication_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("basket.json");
        let mut blocker = Some(acquire_publication_lock(&path).unwrap());
        let pending = staged(&path, b"first");
        let staged_path = pending.path().to_owned();

        persist_with_retry(pending, &path, |delay| {
            assert_eq!(delay.as_millis(), 10);
            assert!(staged_path.is_file());
            assert!(!path.exists());
            drop(blocker.take().expect("release the lock once"));
        })
        .unwrap();
        assert!(blocker.is_none());
        assert!(!staged_path.exists());
        assert_eq!(std::fs::read(path).unwrap(), b"first");
    }

    #[cfg(windows)]
    #[test]
    fn persistent_publication_lock_preserves_the_old_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("basket.json");
        std::fs::write(&path, b"prior").unwrap();
        let blocker = acquire_publication_lock(&path).unwrap();
        let mut waits = Vec::new();
        let error = persist_with_retry(staged(&path, b"new"), &path, |delay| {
            waits.push(delay.as_millis());
        })
        .unwrap_err();

        assert!(matches!(error.raw_os_error(), Some(5 | 32 | 33 | 80 | 183)));
        assert_eq!(waits, [10, 20, 40, 80]);
        assert_eq!(std::fs::read(&path).unwrap(), b"prior");
        drop(blocker);
        assert_eq!(temp.path().read_dir().unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_newer_process_publication_survives_an_older_retry() {
        use std::process::Command;

        const CHILD: &str = "ROVE_TEST_BASKET_TARGET_REPLACEMENT";
        if let Some(root) = std::env::var_os(CHILD) {
            let path = PathBuf::from(root).join("basket.json");
            persist_with_retry(staged(&path, b"new B"), &path, |_| {
                panic!("unexpected contention for B")
            })
            .unwrap();
            return;
        }
        for publication_lock in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("basket.json");
            std::fs::write(&path, b"prior").unwrap();
            let mut blocker = Some(if publication_lock {
                acquire_publication_lock(&path).unwrap()
            } else {
                lock_against_replacement(&path)
            });
            let mut waits = Vec::new();
            let error = persist_with_retry(staged(&path, b"old A"), &path, |delay| {
                waits.push(delay.as_millis());
                drop(blocker.take().unwrap());
                let name = format!(
                    "{}::a_newer_process_publication_survives_an_older_retry",
                    module_path!().split_once("::").unwrap().1
                );
                assert!(Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &name])
                    .env(CHILD, temp.path())
                    .status()
                    .unwrap()
                    .success());
                assert_eq!(std::fs::read(&path).unwrap(), b"new B");
            })
            .unwrap_err();
            assert!(matches!(error.raw_os_error(), Some(5 | 32 | 33 | 80 | 183)));
            assert_eq!(waits, [10]);
            assert_eq!(std::fs::read(&path).unwrap(), b"new B");
            assert_eq!(temp.path().read_dir().unwrap().count(), 1);
        }
    }

    #[cfg(windows)]
    #[test]
    fn save_reports_a_persistent_read_lock_and_preserves_the_old_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let store = BasketStore::with_base(Some(temp.path().join("state")), temp.path());
        let mut basket = Basket::default();
        store.save(&basket).unwrap();
        let path = store.state_path().unwrap();
        let old = std::fs::read(path).unwrap();
        let reader = lock_against_replacement(path);

        basket.introduction = "new snapshot".into();
        let error = store.save(&basket).unwrap_err();
        assert!(matches!(error.raw_os_error(), Some(5 | 32 | 33)));
        assert_eq!(std::fs::read(path).unwrap(), old);
        assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
        drop(reader);
        store.save(&basket).unwrap();
        assert_eq!(store.load().introduction, "new snapshot");
    }

    #[test]
    fn atomically_replaces_workspace_state_and_discard_corrupt_files() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let base = temp.path().join("state");
        let store = BasketStore::with_base(Some(base.clone()), &project);

        let mut basket = Basket::default();
        basket.introduction = "initial questions".into();
        store.save(&basket).unwrap();
        basket.introduction = "updated questions".into();
        store.save(&basket).unwrap();

        let reopened = BasketStore::with_base(Some(base.clone()), &project);
        assert_eq!(reopened.load().introduction, "updated questions");
        assert!(project.read_dir().unwrap().next().is_none());
        let other = BasketStore::with_base(Some(base), &temp.path().join("other"));
        assert!(other.load().introduction.is_empty());

        let path = store.path.as_ref().unwrap();
        assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
        std::fs::write(path, b"interrupted write").unwrap();
        assert!(reopened.load().introduction.is_empty());
    }

    #[test]
    fn round_trips_positions_and_fingerprints_without_persisting_code() {
        let path = WorkspacePath::new("Assets/a.cs").unwrap();
        let mut basket = Basket::default();
        basket.introduction = "question".to_owned();
        let id = basket
            .insert(Entry::new(
                path.clone(),
                LineRange::new(2, 2).unwrap(),
                None,
            ))
            .unwrap();
        basket.edit_note(id, "first note".into());
        assert!(basket.bind_anchor(id, &["before", "do not persist code", "after"]));
        let json = to_json(&basket);
        assert!(!json.to_string().contains("do not persist code"));
        let mut loaded = from_json(&json).unwrap();
        assert_eq!(loaded.items(), basket.items());
        assert_eq!(loaded.introduction, basket.introduction);
        loaded.settle_change(
            &path,
            &["before", "new line", "do not persist code", "after"],
        );
        assert_eq!(loaded.items()[0].lines, LineRange::new(3, 3).unwrap());
        assert!(
            loaded
                .insert(Entry::new(path, LineRange::new(8, 8).unwrap(), None))
                .unwrap()
                > id
        );
    }

    #[test]
    fn rejects_duplicates_and_corrupt_or_unknown_record_shapes() {
        let mut basket = Basket::default();
        basket
            .insert(Entry::new(
                WorkspacePath::new("a.txt").unwrap(),
                LineRange::new(1, 2).unwrap(),
                None,
            ))
            .unwrap();
        let initial = to_json(&basket);
        let mut data = initial.clone();
        data["version"] = json!(2);
        assert!(from_json(&data).is_none());
        let mut data = initial.clone();
        data["entries"][0]["path"] = json!("../a.txt");
        assert!(from_json(&data).is_none());
        let mut data = initial.clone();
        data["entries"]
            .as_array_mut()
            .unwrap()
            .push(initial["entries"][0].clone());
        assert!(from_json(&data).is_none());
    }
}
