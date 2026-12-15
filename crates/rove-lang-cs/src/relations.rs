//! v4 relation contract (#430). Usage rows are joined by occurrence ordinal.
use crate::index::{Occurrence, Role};

/// A usage record has the same ordinal as its occurrence (including definitions).
pub const USAGE_FORMAT_VERSION: u32 = 4;

/// Mutually exclusive categories except for compound reads and writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Usage {
    Unknown = 0,
    Read = 1,
    Write = 2,
    ReadWrite = 3,
    Invocation = 4,
    MethodGroup = 5,
    Type = 6,
}

impl Usage {
    pub fn reads(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite)
    }

    pub fn writes(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
}

/// The target and UTF-8 source span come from the matching occurrence.
/// A missing caller is allowed for calls outside an indexed member.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsageRecord {
    caller: Option<u32>,
    usage: Usage,
}

impl Default for UsageRecord {
    fn default() -> Self {
        Self {
            caller: None,
            usage: Usage::Unknown,
        }
    }
}

impl UsageRecord {
    pub(crate) fn remap(mut self, map: impl FnOnce(u32) -> u32) -> Self {
        self.caller = self.caller.map(map);
        self
    }

    /// u32::MAX is reserved. A method group is not an invocation.
    pub fn new(caller: Option<u32>, usage: Usage) -> Option<Self> {
        if caller.is_some() && (usage != Usage::Invocation || caller == Some(u32::MAX)) {
            return None;
        }
        Some(Self { caller, usage })
    }

    pub fn decode(bytes: [u8; 8]) -> Option<Self> {
        let (caller, usage) = bytes.split_first_chunk::<4>()?;
        let caller = u32::from_le_bytes(*caller);
        let usage = match u32::from_le_bytes(usage.try_into().ok()?) {
            0 => Usage::Unknown,
            1 => Usage::Read,
            2 => Usage::Write,
            3 => Usage::ReadWrite,
            4 => Usage::Invocation,
            5 => Usage::MethodGroup,
            6 => Usage::Type,
            _ => return None,
        };
        Self::new((caller != u32::MAX).then_some(caller), usage)
    }

    pub fn encode(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.caller.unwrap_or(u32::MAX).to_le_bytes());
        bytes[4..].copy_from_slice(&(self.usage as u32).to_le_bytes());
        bytes
    }

    /// Validate the join before exposing either endpoint. Never infer an exact
    /// edge from a candidate, a definition or a missing caller.
    pub fn bind(self, site: &Occurrence, symbol_count: u32) -> Option<BoundUsage<'_>> {
        if site.symbol >= symbol_count || self.caller.is_some_and(|id| id >= symbol_count) {
            return None;
        }
        if ![Role::DEF, Role::REF, Role::REF | Role::CANDIDATE].contains(&site.role)
            || (site.role != Role::REF && self.usage != Usage::Unknown)
        {
            return None;
        }
        Some(BoundUsage { site, record: self })
    }
}

pub struct BoundUsage<'a> {
    site: &'a Occurrence,
    record: UsageRecord,
}

impl<'a> BoundUsage<'a> {
    pub fn usage(&self) -> Usage {
        self.record.usage
    }

    /// Directed static call, with target symbol and location in the occurrence.
    pub fn call(&self) -> Option<(u32, &'a Occurrence)> {
        Some((self.record.caller?, self.site))
    }
}

/// Required at query entry and before publishing results. A v3 index lacks
/// usage records and requires a rebuild.
pub fn check_usage_table(
    format: u32,
    occurrences: u32,
    rows: u32,
    cancel: &rove_base::Cancellation,
) -> rove_base::Result<()> {
    cancel.check()?;
    if format != USAGE_FORMAT_VERSION || rows != occurrences {
        return Err(rove_base::Error::NotReady);
    }
    Ok(())
}

/// BaseType covers direct base classes and interfaces. Implements instead
/// connects *members*; treating it as a type edge would pollute both trees.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TypeEdge {
    pub derived: u32,
    pub base: u32,
}

impl TypeEdge {
    pub fn from_relation(row: &crate::index::Relation) -> Option<Self> {
        (row.kind == crate::index::REL_BASE_TYPE).then_some(Self {
            derived: row.from,
            base: row.to,
        })
    }
}
