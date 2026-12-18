use super::model::{parent_path, FilteredEntries};
use rove_base::WorkspacePath;
use rove_workspace::{Entry, EntryKind, Workspace};
use std::collections::BTreeMap;

pub(super) fn entries(
    paths: impl IntoIterator<Item = String>,
    workspace: &dyn Workspace,
) -> FilteredEntries {
    let mut nodes = BTreeMap::new();
    for path in paths {
        let mut current = Some(path.as_str());
        let mut excluded = false;
        while let Some(part) = current {
            let Ok(workspace_path) = WorkspacePath::new(part) else {
                excluded = true;
                break;
            };
            if workspace
                .rules(&workspace_path)
                .is_ok_and(|rules| rules.excluded)
            {
                excluded = true;
                break;
            }
            current = parent_path(part);
        }
        if excluded {
            continue;
        }
        nodes.insert(path.clone(), EntryKind::File);
        let mut current = parent_path(&path).map(str::to_owned);
        while let Some(dir) = current {
            current = parent_path(&dir).map(str::to_owned);
            nodes.insert(dir, EntryKind::Directory);
        }
    }
    let mut result = FilteredEntries::new();
    for (path, kind) in nodes {
        if let Ok(workspace_path) = WorkspacePath::new(&path) {
            result
                .entry(parent_path(&path).unwrap_or_default().to_owned())
                .or_default()
                .push(Entry {
                    path: workspace_path,
                    kind,
                });
        }
    }
    result
}
