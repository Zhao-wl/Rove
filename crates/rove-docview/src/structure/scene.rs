//! Unity's document order is unrelated to scene parentage. Keep object indices
//! as stable identities and materialize only one level of outline rows at a time.
use super::*;
use crate::unity::{Asset, Resolution};
use rove_syntax::{Symbol, SymbolKind};

pub(super) struct Scene {
    pub path: std::path::PathBuf,
    pub asset: Asset,
    pub parents: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
    warnings: Vec<bool>,
}

impl Scene {
    pub fn build(path: &std::path::Path, asset: Asset, cancel: &Cancellation) -> Result<Self> {
        let objects = asset.objects();
        let n = objects.len();
        let mut owners = vec![None; n];
        let mut warnings = vec![false; n];
        let mut transforms = vec![false; n];
        for (i, o) in objects.iter().enumerate() {
            cancel.check()?;
            for r in &o.references {
                cancel.check()?;
                let target = match asset.resolve(r) {
                    Resolution::Object(t) => t,
                    Resolution::Missing | Resolution::Duplicate => {
                        warnings[i] = true;
                        continue;
                    }
                    _ => continue,
                };
                if r.field.as_deref() == Some("m_GameObject")
                    && objects[target].class_id == 1
                    && o.class_id != 1
                {
                    owners[i] = Some(target);
                }
            }
        }
        // m_GameObject is authoritative. Recover omitted backreferences from component lists.
        for (i, o) in objects.iter().enumerate().filter(|(_, o)| o.class_id == 1) {
            cancel.check()?;
            for r in o
                .references
                .iter()
                .filter(|r| r.field.as_deref() == Some("component"))
            {
                if let Resolution::Object(t) = asset.resolve(r) {
                    if objects[t].class_id != 1 && *owners[t].get_or_insert(i) != i {
                        warnings[i] = true;
                    }
                }
            }
        }
        let mut parents = owners.clone();
        for (i, o) in objects
            .iter()
            .enumerate()
            .filter(|(_, o)| matches!(o.class_id, 4 | 224))
        {
            cancel.check()?;
            let Some(owner) = owners[i] else {
                warnings[i] = true;
                continue;
            };
            if std::mem::replace(&mut transforms[owner], true) {
                warnings[owner] = true;
                continue;
            }
            let Some(r) = o
                .references
                .iter()
                .find(|r| r.field.as_deref() == Some("m_Father"))
            else {
                continue;
            };
            if r.file_id == 0 {
                continue;
            }
            if let Resolution::Object(t) = asset.resolve(r) {
                if matches!(objects[t].class_id, 4 | 224) && owners[t].is_some() {
                    parents[owner] = owners[t];
                    continue;
                }
            }
            warnings[owner] = true;
        }
        // Recover a missing m_Father from m_Children, but never override an
        // explicit root or infer across a prefab boundary.
        let explicit: Vec<_> = objects
            .iter()
            .map(|o| {
                o.references
                    .iter()
                    .any(|r| r.field.as_deref() == Some("m_Father"))
            })
            .collect();
        for (i, o) in objects
            .iter()
            .enumerate()
            .filter(|(_, o)| matches!(o.class_id, 4 | 224))
        {
            cancel.check()?;
            let Some(owner) = owners[i] else {
                continue;
            };
            for r in o
                .references
                .iter()
                .filter(|r| r.field.as_deref() == Some("m_Children"))
            {
                let Resolution::Object(t) = asset.resolve(r) else {
                    continue;
                };
                if !matches!(objects[t].class_id, 4 | 224) || explicit[t] {
                    continue;
                }
                if let Some(child) = owners[t] {
                    if *parents[child].get_or_insert(owner) != owner {
                        warnings[child] = true;
                    }
                }
            }
        }
        // Iterative three-colour walk. Cut one edge per cycle, retaining every object.
        let mut colour = vec![0; n];
        let mut chain = Vec::new();
        for start in 0..n {
            let mut cursor = Some(start);
            while let Some(i) = cursor {
                cancel.check()?;
                if colour[i] == 1 {
                    parents[i] = None;
                    warnings[i] = true;
                }
                if colour[i] != 0 {
                    break;
                }
                colour[i] = 1;
                chain.push(i);
                cursor = parents[i];
            }
            for i in chain.drain(..) {
                colour[i] = 2;
            }
        }
        let mut children = vec![Vec::new(); n];
        for (i, p) in parents.iter().enumerate() {
            if let Some(p) = p {
                children[*p].push(i);
            }
        }
        Ok(Self {
            path: path.into(),
            asset,
            parents,
            children,
            warnings,
        })
    }

    pub fn row(&self, i: usize, lines: &LineIndex) -> Result<StructureNode> {
        let o = self.asset.objects().get(i).ok_or(Error::NotFound)?;
        let start = lines.at(o.range.start);
        let name = o
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&o.kind);
        Ok(StructureNode {
            id: StructureNodeId(i as u64),
            symbol: Symbol {
                name: name.into(),
                kind: if o.class_id == 1 {
                    SymbolKind::Object
                } else {
                    SymbolKind::Field
                },
                range: Span::new(start, lines.at(o.range.end))?,
                selection: Span::new(lines.at(o.id_range.start), lines.at(o.id_range.end))?,
                children: Arc::from([]),
            },
            path: format!("&{}", o.file_id).into(),
            value_preview: format!(
                "{}{} &{} · L{}",
                if self.warnings[i] { "⚠ " } else { "" },
                o.kind,
                o.file_id,
                start.line.0 + 1
            )
            .into(),
            children: self.children[i].is_empty().then(|| Arc::from([])),
        })
    }

    pub fn rows(
        &self,
        parent: Option<usize>,
        lines: &LineIndex,
        cancel: &Cancellation,
    ) -> Result<Arc<[StructureNode]>> {
        let mut out = Vec::new();
        let mut add = |i| {
            cancel.check()?;
            out.push(self.row(i, lines)?);
            Ok::<_, Error>(())
        };
        if let Some(i) = parent {
            for &child in self.children.get(i).ok_or(Error::NotFound)? {
                add(child)?;
            }
        } else {
            for (i, p) in self.parents.iter().enumerate() {
                if p.is_none() {
                    add(i)?;
                }
            }
        }
        Ok(out.into())
    }

    pub fn at(&self, byte: usize) -> Option<usize> {
        let objects = self.asset.objects();
        let i = objects
            .partition_point(|o| o.range.start <= byte)
            .checked_sub(1)?;
        objects[i].range.contains(&byte).then_some(i)
    }
}

impl ParsedStructure {
    pub fn parse_asset(
        path: &std::path::Path,
        version: Version,
        text: Arc<str>,
        limit: usize,
        cancel: &Cancellation,
    ) -> Result<Self> {
        let Some(asset) =
            Asset::parse(path, text.as_bytes(), cancel)?.filter(|a| !a.objects().is_empty())
        else {
            return Self::parse(StructuredLanguage::Yaml, version, text, limit, cancel);
        };
        let lines = LineIndex::new(&text, cancel)?;
        let scene = Scene::build(path, asset, cancel)?;
        let roots = scene.rows(None, &lines, cancel)?;
        Ok(Self(Arc::new(Document {
            language: StructuredLanguage::Yaml,
            version,
            text,
            tree: None,
            lines,
            limit,
            roots,
            cache: Mutex::new(Vec::new()),
            reusable: Mutex::new(Reusable::new()),
            scene: Some(scene),
        })))
    }

    pub fn is_unity(&self) -> bool {
        self.0.scene.is_some()
    }

    pub fn unity_parent(&self, id: StructureNodeId) -> Option<StructureNodeId> {
        self.0
            .scene
            .as_ref()?
            .parents
            .get(id.0 as usize)?
            .map(|p| StructureNodeId(p as u64))
    }

    pub(super) fn scene_offset(&self, pos: Position) -> Option<usize> {
        let start = *self.0.lines.0.get(pos.line.0 as usize)?;
        let byte = start.checked_add(pos.column.0 as usize)?;
        (byte <= self.0.text.len() && self.0.lines.at(byte) == pos).then_some(byte)
    }

    /// Only expose actual serialized reference values, never comments or matching names.
    pub fn unity_link(&self, position: Position) -> Option<&crate::unity::Reference> {
        let scene = self.0.scene.as_ref()?;
        let byte = self.scene_offset(position)?;
        let refs = &scene.asset.objects()[scene.at(byte)?].references;
        let r = refs.get(refs.partition_point(|r| {
            r.guid_range
                .as_ref()
                .map_or(r.id_range.end, |g| g.end.max(r.id_range.end))
                <= byte
        }))?;
        (r.id_range.contains(&byte) || r.guid_range.as_ref().is_some_and(|g| g.contains(&byte)))
            .then_some(r)
    }

    pub fn unity_definition(&self, position: Position) -> Option<TextRange> {
        let scene = self.0.scene.as_ref()?;
        let r = self.unity_link(position)?;
        let Resolution::Object(i) = scene.asset.resolve(r) else {
            return None;
        };
        let id = &scene.asset.objects()[i].id_range;
        Span::new(self.0.lines.at(id.start), self.0.lines.at(id.end)).ok()
    }
}
