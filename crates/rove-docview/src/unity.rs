//! Single-file Unity text assets. All ranges are half-open UTF-8 byte offsets
//! into the original bytes (including a possible BOM). No workspace I/O.
use crate::structure::{parse_tree, StructuredLanguage};
use rove_base::{Cancellation, Result};
use std::{collections::HashMap, ops::Range, path::Path};
use tree_sitter::Node;

#[derive(Debug)]
pub struct Asset {
    objects: Vec<Object>,
    /// Headers or documents that could not be parsed. Never resolve through them.
    pub invalid: Vec<Range<usize>>,
    ids: HashMap<i64, Resolution>,
}

#[derive(Debug)]
pub struct Object {
    pub class_id: u32,
    pub file_id: i64,
    pub stripped: bool,
    pub range: Range<usize>,
    pub id_range: Range<usize>,
    pub kind: String,
    pub name: Option<String>,
    pub references: Vec<Reference>,
}

#[derive(Debug)]
pub struct Reference {
    pub field: Option<String>,
    pub file_id: i64,
    pub id_range: Range<usize>,
    /// A GUID, even if unresolved, prevents fallback to a same-number local object.
    pub guid: Option<String>,
    pub guid_range: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution {
    Null,
    External,
    Missing,
    Duplicate,
    /// Index in Asset::objects.
    Object(usize),
}

impl Asset {
    /// Source order is stable for this snapshot, including duplicate IDs.
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    pub fn unique_id_range(&self, id: i64) -> Option<Range<usize>> {
        let Resolution::Object(i) = self.ids.get(&id)? else {
            return None;
        };
        Some(self.objects[*i].id_range.clone())
    }

    pub fn resolve(&self, reference: &Reference) -> Resolution {
        if reference.file_id == 0 {
            Resolution::Null
        } else if reference.guid.is_some() {
            Resolution::External
        } else {
            self.ids
                .get(&reference.file_id)
                .copied()
                .unwrap_or(Resolution::Missing)
        }
    }

    /// None leaves the existing YAML / binary viewer in control.
    pub fn parse(path: &Path, bytes: &[u8], cancel: &Cancellation) -> Result<Option<Self>> {
        cancel.check()?;
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            return Ok(None);
        };
        if !["prefab", "unity", "asset"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
        {
            return Ok(None);
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Ok(None);
        };
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut offset = text.len() - body.len();
        let mut headers = Vec::new();
        for line in body.split_inclusive('\n') {
            cancel.check()?;
            if line.contains('\0') {
                return Ok(None);
            }
            if line
                .strip_prefix("---")
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
            {
                headers.push((offset, line));
            }
            offset += line.len();
        }
        if !headers.iter().any(|(_, line)| {
            line.strip_prefix("---")
                .is_some_and(|tail| tail.trim_start().starts_with("!u!"))
        }) {
            return Ok(None);
        }
        let mut asset = Self {
            objects: Vec::new(),
            invalid: Vec::new(),
            ids: HashMap::new(),
        };
        for (i, &(start, header)) in headers.iter().enumerate() {
            cancel.check()?;
            let end = headers.get(i + 1).map_or(text.len(), |h| h.0);
            let range = start..end;
            let Some(mut object) = Object::header(header, range.clone()) else {
                asset.invalid.push(range);
                continue;
            };
            let base = start + header.len();
            let source = &text[base..end];
            let tree = parse_tree(StructuredLanguage::Yaml, source, None, cancel)?;
            let root = tree.root_node();
            let valid = !root.has_error() && object.collect(root, source, base, cancel)?;
            let resolution = if valid {
                Resolution::Object(asset.objects.len())
            } else {
                Resolution::Missing
            };
            asset
                .ids
                .entry(object.file_id)
                .and_modify(|r| *r = Resolution::Duplicate)
                .or_insert(resolution);
            if valid {
                asset.objects.push(object)
            } else {
                asset.invalid.push(range)
            }
        }
        cancel.check()?;
        Ok(Some(asset))
    }
}

fn pairs(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    (0..node.named_child_count())
        .filter_map(move |i| node.named_child(i as _))
        .filter(|n| matches!(n.kind(), "block_mapping_pair" | "flow_pair"))
}

fn value(node: Node<'_>) -> Option<Node<'_>> {
    let mut v = node.child_by_field_name("value")?;
    while matches!(v.kind(), "flow_node" | "block_node") {
        v = v.named_child(0)?;
    }
    Some(v)
}

fn key<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    Some(&source[node.child_by_field_name("key")?.byte_range()])
}

fn scalar(raw: &str) -> String {
    if raw.starts_with('"') {
        serde_json::from_str(raw).unwrap_or_else(|_| raw.to_owned())
    } else if let Some(s) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        s.replace("''", "'")
    } else {
        raw.to_owned()
    }
}

impl Object {
    fn header(header: &str, range: Range<usize>) -> Option<Self> {
        let mut parts = header.split('#').next()?.split_whitespace();
        if parts.next()? != "---" {
            return None;
        }
        let class_id = parts.next()?.strip_prefix("!u!")?.parse().ok()?;
        let id = parts.next()?.strip_prefix('&')?;
        let file_id = id.parse().ok()?;
        let stripped = match parts.next() {
            Some("stripped") => true,
            None => false,
            _ => return None,
        };
        if parts.next().is_some() || file_id == 0 {
            return None;
        }
        let start = range.start + header.find('&')? + 1;
        Some(Self {
            class_id,
            file_id,
            stripped,
            range,
            id_range: start..start + id.len(),
            kind: String::new(),
            name: None,
            references: Vec::new(),
        })
    }

    fn collect(
        &mut self,
        root: Node<'_>,
        source: &str,
        base: usize,
        cancel: &Cancellation,
    ) -> Result<bool> {
        let mut cursor = root.walk();
        while cursor.node().kind() != "block_mapping" {
            cancel.check()?;
            if !matches!(cursor.node().kind(), "stream" | "document" | "block_node") {
                return Ok(false);
            }
            if !cursor.goto_first_child() {
                return Ok(false);
            }
            while matches!(cursor.node().kind(), "comment" | "---") {
                if !cursor.goto_next_sibling() {
                    return Ok(false);
                }
            }
        }
        let mut entries = pairs(cursor.node());
        let Some(entry) = entries.next() else {
            return Ok(false);
        };
        let (Some(kind), Some(fields)) = (key(entry, source), value(entry)) else {
            return Ok(false);
        };
        if entries.next().is_some() || !matches!(fields.kind(), "block_mapping" | "flow_mapping") {
            return Ok(false);
        }
        self.kind = kind.to_owned();
        let mut stack = vec![(fields, None)];
        while let Some((node, field)) = stack.pop() {
            cancel.check()?;
            if matches!(node.kind(), "flow_mapping" | "block_mapping") {
                let mut id = None;
                let mut guid = None;
                let mut guid_range = None;
                for pair in pairs(node) {
                    cancel.check()?;
                    let Some(k) = key(pair, source) else { continue };
                    let val = value(pair);
                    let raw = val.map_or("", |v| &source[v.byte_range()]);
                    match k {
                        "m_Name" if node == fields => self.name = Some(scalar(raw)),
                        "fileID" => {
                            let (Some(v), Ok(number)) = (val, raw.parse::<i64>()) else {
                                return Ok(false);
                            };
                            if id
                                .replace((number, base + v.start_byte()..base + v.end_byte()))
                                .is_some()
                            {
                                return Ok(false);
                            }
                        }
                        "guid" => {
                            guid_range = val.map(|v| base + v.start_byte()..base + v.end_byte());
                            if guid.replace(scalar(raw)).is_some() {
                                return Ok(false);
                            }
                        }
                        _ => {
                            if let Some(v) = val {
                                stack.push((v, Some(k)))
                            }
                        }
                    }
                }
                if let Some((file_id, id_range)) = id {
                    self.references.push(Reference {
                        field: field.map(str::to_owned),
                        file_id,
                        id_range,
                        guid,
                        guid_range,
                    });
                }
            } else if matches!(
                node.kind(),
                "block_sequence"
                    | "flow_sequence"
                    | "block_sequence_item"
                    | "flow_node"
                    | "block_node"
            ) {
                let mut walk = node.walk();
                for child in node.named_children(&mut walk) {
                    cancel.check()?;
                    stack.push((child, field));
                }
            }
        }
        self.references.sort_unstable_by_key(|r| r.id_range.start);
        Ok(true)
    }
}
