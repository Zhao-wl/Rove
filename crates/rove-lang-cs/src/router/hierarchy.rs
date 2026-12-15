//! Direct type edges. Numeric IDs are valid only within the originating snapshot.
use super::*;

#[derive(Clone)]
pub struct TypeNode {
    pub label: String,
    pub definitions: Vec<Target>,
    pub calls: Vec<Target>,
    pub recursive: bool,
    symbol: u32,
    path: Arc<[u32]>,
    snapshot: std::sync::Weak<dyn IndexHolder>,
    generation: u64,
}

impl CsRouter {
    pub fn type_node_current(&self, node: &TypeNode) -> bool {
        self.semantic.snapshot().is_some_and(|s| {
            s.trusted
                && s.generation == node.generation
                && node.snapshot.ptr_eq(&Arc::downgrade(&s.holder))
                && self.semantic_status() == SemanticStatus::Ready
                && !self.semantic.has_stale()
        })
    }

    pub fn type_root(&self, point: &QueryPoint, cancel: &Cancellation) -> Result<TypeNode> {
        self.hierarchy_root(point, false, cancel)
    }

    pub fn call_root(&self, point: &QueryPoint, cancel: &Cancellation) -> Result<TypeNode> {
        self.hierarchy_root(point, true, cancel)
    }

    fn hierarchy_root(
        &self,
        point: &QueryPoint,
        calls: bool,
        cancel: &Cancellation,
    ) -> Result<TypeNode> {
        cancel.check()?;
        let (rel, doc) = self.open_point(point)?;
        let Located::Symbol {
            snap,
            occurrence,
            cap,
            ..
        } = self.locate(&rel, doc.as_ref(), point.position)
        else {
            return Err(Error::NotReady);
        };
        if cap.precision != Precision::Exact || occurrence.role & Role::CANDIDATE != 0 {
            return Err(Error::NotReady);
        }
        let node = self.type_node(&snap, occurrence.symbol, &[], calls, cancel)?;
        self.type_node_current(&node)
            .then_some(node)
            .ok_or(Error::Stale)
    }

    fn type_node(
        &self,
        snap: &L2Snapshot,
        symbol: u32,
        ancestors: &[u32],
        calls: bool,
        cancel: &Cancellation,
    ) -> Result<TypeNode> {
        let index = snap.holder.view();
        if !calls && index.kind(symbol) != Some(KIND_NAMED_TYPE)
            || calls && ancestors.is_empty() && index.kind(symbol) != Some(KIND_METHOD)
        {
            return Err(Error::NotReady);
        }
        let mut mapper = ResultMapper::new(self, index, Cap::of(snap));
        let mut definitions = Vec::new();
        for site in index.definitions(symbol) {
            cancel.check()?;
            let routed = mapper
                .map(&site, TargetRole::Definition)
                .ok_or(Error::Stale)?;
            if routed.precision != Precision::Exact {
                return Err(Error::Stale);
            }
            definitions.push(routed.target);
        }
        if definitions.is_empty() {
            let key = index.global_key(symbol).ok_or(Error::NotReady)?;
            definitions.push(Target {
                resource: Resource::Virtual(format!("{METADATA_SCHEME}{key}").into()),
                range: empty_range(Position::default()),
                selection: empty_range(Position::default()),
            });
        }
        let mut path = ancestors.to_vec();
        path.push(symbol);
        Ok(TypeNode {
            label: index.display(symbol).ok_or(Error::NotReady)?.to_owned(),
            definitions,
            calls: Vec::new(),
            recursive: ancestors.contains(&symbol),
            symbol,
            path: path.into(),
            snapshot: Arc::downgrade(&snap.holder),
            generation: snap.generation,
        })
    }

    /// Only invocation records with an explicit enclosing symbol form edges.
    /// Interface dispatch remains on the statically bound method.
    pub fn call_children(
        &self,
        node: &TypeNode,
        incoming: bool,
        cancel: &Cancellation,
    ) -> Result<Vec<TypeNode>> {
        cancel.check()?;
        if node.recursive {
            return Ok(vec![]);
        }
        let snap = self.semantic.snapshot().ok_or(Error::NotReady)?;
        if !node.snapshot.ptr_eq(&Arc::downgrade(&snap.holder)) || !self.type_node_current(node) {
            return Err(Error::Stale);
        }
        let index = snap.holder.view();
        let mut mapper = ResultMapper::new(self, index, Cap::of(&snap));
        let mut grouped = std::collections::BTreeMap::<u32, Vec<Target>>::new();
        let mut seen = HashSet::new();
        index.visit_call_candidates(node.symbol, incoming, cancel, |site, record| {
            cancel.check()?;
            let Some((caller, site)) = record
                .bind(&site, index.symbol_count())
                .and_then(|b| b.call())
            else {
                return Ok(());
            };
            let other = if incoming && site.symbol == node.symbol {
                caller
            } else if !incoming && caller == node.symbol {
                site.symbol
            } else {
                return Ok(());
            };
            if seen.insert((other, site.file, site.line, site.col.0, site.len)) {
                let routed = mapper
                    .map(site, TargetRole::Reference)
                    .ok_or(Error::Stale)?;
                if routed.precision != Precision::Exact {
                    return Err(Error::Stale);
                }
                grouped.entry(other).or_default().push(routed.target);
            }
            Ok(())
        })?;
        let mut children = Vec::with_capacity(grouped.len());
        for (id, calls) in grouped {
            cancel.check()?;
            let mut child = self.type_node(&snap, id, &node.path, true, cancel)?;
            child.calls = calls;
            children.push(child);
        }
        children.sort_by(|a, b| a.label.cmp(&b.label).then(a.symbol.cmp(&b.symbol)));
        cancel.check()?;
        if !self.type_node_current(node) {
            return Err(Error::Stale);
        }
        Ok(children)
    }

    pub fn type_children(
        &self,
        node: &TypeNode,
        up: bool,
        cancel: &Cancellation,
    ) -> Result<Vec<TypeNode>> {
        cancel.check()?;
        let snap = self.semantic.snapshot().ok_or(Error::NotReady)?;
        if !node.snapshot.ptr_eq(&Arc::downgrade(&snap.holder)) || !self.type_node_current(node) {
            return Err(Error::Stale);
        }
        let index = snap.holder.view();
        let edges = if up {
            index.bases(node.symbol)
        } else {
            index.implementations(node.symbol)
        };
        let mut seen: HashSet<_> = node.path.iter().copied().collect();
        let mut children = Vec::new();
        for edge in edges {
            cancel.check()?;
            let Some(edge) = crate::relations::TypeEdge::from_relation(&edge) else {
                continue;
            };
            let id = if up { edge.base } else { edge.derived };
            if seen.insert(id) {
                children.push(self.type_node(&snap, id, &node.path, false, cancel)?)
            }
        }
        children.sort_by(|a, b| a.label.cmp(&b.label).then(a.symbol.cmp(&b.symbol)));
        cancel.check()?;
        if !self.type_node_current(node) {
            return Err(Error::Stale);
        }
        Ok(children)
    }
}
