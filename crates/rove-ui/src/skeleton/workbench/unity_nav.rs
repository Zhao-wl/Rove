//! GUID resolution never searches by basename. Both the source revision and the
//! workspace mapping must still agree when an asynchronous target arrives.
use super::*;
use rove_docview::Structure;
use rove_workspace::{unity_guid::Lookup, Folder};

const MISSING: &str = "nav.unity.missing";
const CHANGED: &str = "nav.unity.changed";
const INVALID: &str = "nav.unity.invalid";
const BINARY: &str = "nav.unity.binary";
const PENDING: &str = "nav.unity.pending";

struct Link {
    guid: String,
    id: i64,
    script: bool,
    doc: DocumentId,
    version: Version,
    at: Position,
}

fn checked_asset(
    folder: &Folder,
    absolute: &std::path::Path,
) -> Result<std::path::PathBuf, &'static str> {
    let real = absolute.canonicalize().map_err(|_| MISSING)?;
    if !real.starts_with(folder.root().canonicalize().map_err(|_| MISSING)?) {
        return Err(MISSING);
    }
    Ok(real)
}

fn resolve(
    folder: &Folder,
    path: &WorkspacePath,
    link: &Link,
    cancel: &Cancellation,
) -> Result<(Target, bool), &'static str> {
    use std::io::Read;
    let absolute = folder.absolute(path);
    let real = checked_asset(folder, &absolute)?;
    let script = real
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("cs"));
    if link.script && !script {
        return Err(INVALID);
    }
    let file = std::fs::File::open(&real).map_err(|_| MISSING)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(MISSING);
    }
    let mut bytes = Vec::new();
    let limit = rove_buffer::diff::MAX_BYTES;
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| MISSING)?;
    if bytes.len() > limit || bytes.contains(&0) {
        return Err(BINARY);
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| BINARY)?
        .trim_start_matches('\u{feff}');
    let mut selection = TextRange::new(Position::default(), Position::default()).unwrap();
    let mut unresolved = false;
    if !script && link.id != 0 {
        unresolved = true;
        if let Some(asset) = rove_docview::unity::Asset::parse(&real, text.as_bytes(), cancel)
            .map_err(|_| CHANGED)?
        {
            if let Some(range) = asset.unique_id_range(link.id) {
                let prefix = &text.as_bytes()[..range.start];
                let start = Position {
                    line: Line(prefix.iter().filter(|&&b| b == b'\n').count() as u64),
                    column: rove_base::Utf8Column(
                        prefix.iter().rev().take_while(|&&b| b != b'\n').count() as u64,
                    ),
                };
                selection = TextRange::new(
                    start,
                    Position {
                        line: start.line,
                        column: rove_base::Utf8Column(start.column.0 + range.len() as u64),
                    },
                )
                .unwrap();
                unresolved = false;
            }
        }
    }
    Ok((
        Target {
            resource: Resource::Workspace(path.clone()),
            range: selection.clone(),
            selection,
        },
        unresolved,
    ))
}

impl Workbench {
    fn asset_link(
        &self,
        group: EditorGroupId,
        secondary: bool,
        position: Option<Position>,
        cx: &App,
    ) -> Option<Link> {
        let doc = self.shown_document(group, secondary)?;
        let entry = self.structured.documents.get(&doc.id)?;
        if entry.snapshot.version() != doc.text.version() || entry.resource != doc.resource {
            return None;
        }
        let at = position.or_else(|| {
            Some(
                self.group_code(group, secondary)?
                    .read(cx)
                    .selection()
                    .active,
            )
        })?;
        let r = entry.snapshot.unity_link(at)?;
        Some(Link {
            guid: r.guid.clone()?,
            id: r.file_id,
            script: r.field.as_deref() == Some("m_Script"),
            doc: doc.id,
            version: doc.text.version(),
            at,
        })
    }

    pub(in crate::skeleton::workbench) fn has_asset_link(
        &self,
        group: EditorGroupId,
        secondary: bool,
        cx: &App,
    ) -> bool {
        self.asset_link(group, secondary, None, cx).is_some()
    }
    fn asset_message(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let _ = shell::view::report(
            self,
            STATUS_KEY,
            Reason::Receipt,
            Message::key(key),
            Arc::from([]),
            cx,
        );
    }

    pub(super) fn navigate_asset(
        &mut self,
        group: EditorGroupId,
        secondary: bool,
        position: Option<Position>,
        aside: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(link) = self.asset_link(group, secondary, position, cx) else {
            return false;
        };
        let Some(folder) = self.explorer.read(cx).operations_folder().cloned() else {
            self.asset_message(MISSING, cx);
            return true;
        };
        let Some(index) = self.nav.unity_guids.clone() else {
            self.asset_message(PENDING, cx);
            return true;
        };
        let path = match index.lookup(&folder, &link.guid) {
            Ok(Lookup::Found(p)) => p,
            other => {
                self.asset_message(
                    match other {
                        Ok(Lookup::Ambiguous) => "nav.unity.ambiguous",
                        Err(Error::NotReady) => PENDING,
                        Err(_) => INVALID,
                        _ => MISSING,
                    },
                    cx,
                );
                return true;
            }
        };
        self.nav.unity_cancel.cancel();
        self.nav.unity_cancel = Cancellation::default();
        let cancel = self.nav.unity_cancel.clone();
        self.nav.epoch += 1;
        let epoch = self.nav.epoch;
        let rev = folder.revision();
        let task = cx.background_executor().spawn(async move {
            let result = resolve(&folder, &path, &link, &cancel);
            (folder, path, link, result)
        });
        cx.spawn(async move |this, cx| {
            let (folder, path, link, result) = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.nav.epoch != epoch
                    || !v
                        .asset_link(group, secondary, position, cx)
                        .is_some_and(|now| {
                            now.doc == link.doc && now.version == link.version && now.at == link.at
                        })
                {
                    return;
                }
                if folder.revision() != rev
                    || !v
                        .nav
                        .unity_guids
                        .as_ref()
                        .is_some_and(|i| Arc::ptr_eq(i, &index))
                    || !matches!(index.lookup(&folder,&link.guid),Ok(Lookup::Found(p)) if p==path)
                {
                    v.asset_message(CHANGED, cx);
                    return;
                }
                match result {
                    Err(key) => v.asset_message(key, cx),
                    Ok((target, missing)) => {
                        if v.editor
                            .groups
                            .values()
                            .flat_map(|g| &g.tabs)
                            .any(|t| t.resource == target.resource && t.dirty)
                        {
                            v.asset_message(CHANGED, cx);
                            return;
                        }
                        v.jump(&target, aside, group, None);
                        if missing {
                            v.asset_message("nav.unity.unresolved", cx);
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_workspace::WorkspaceConfig;
    #[test]
    fn unity_guid_target_rejects_binary_missing_and_mismatched_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = WorkspacePath::new("A.asset").unwrap();
        let absolute = tmp.path().join("A.asset");
        let folder =
            Folder::start(tmp.path(), WorkspaceConfig::default().without_watching()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("A.asset");
        std::fs::write(&outside, b"same name outside workspace").unwrap();
        assert_eq!(checked_asset(&folder, &outside), Err(MISSING));
        assert!(WorkspacePath::new("../A.asset").is_err());
        let mut link = Link {
            guid: "11111111111111111111111111111111".into(),
            id: 9,
            script: false,
            doc: DocumentId(1),
            version: Version(1),
            at: Position::default(),
        };
        let cancel = Cancellation::default();
        assert!(matches!(
            resolve(&folder, &path, &link, &cancel),
            Err(MISSING)
        ));
        std::fs::write(&absolute, b"binary\0data").unwrap();
        assert!(matches!(
            resolve(&folder, &path, &link, &cancel),
            Err(BINARY)
        ));
        std::fs::write(
            &absolute,
            "--- !u!1 &9\nGameObject:\n  m_Name: A\n--- !u!1 &9\nGameObject:\n  m_Name: B\n",
        )
        .unwrap();
        assert!(resolve(&folder, &path, &link, &cancel).unwrap().1);
        link.script = true;
        assert!(matches!(
            resolve(&folder, &path, &link, &cancel),
            Err(INVALID)
        ));
        folder.cancel();
    }
}
