//! Read-only line comparison for #432. Input must be decoded UTF-8 snapshots
//! without newline normalization. Every range is zero-based and half-open.
use rove_base::{Cancellation, Result};
use std::ops::Range;

/// Per side. Two line-offset arrays use at most 16 MiB together.
pub const MAX_BYTES: usize = crate::size::DEFAULT_HUGE_FILE_BYTES as usize;
pub const MAX_LINES: usize = 2_000_000;
// Triangular trace: ~8 MiB of u32 positions. Limit repeated long-line probes too.
const MAX_EDITS: usize = 2048;
const MAX_PROBE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub lines: Range<usize>,
    pub bytes: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub left: Span,
    pub right: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Insert,
    Delete,
    Replace,
}

impl Change {
    pub fn kind(&self) -> Kind {
        if self.left.lines.is_empty() {
            Kind::Insert
        } else if self.right.lines.is_empty() {
            Kind::Delete
        } else {
            Kind::Replace
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Comparison {
    /// A NUL or invalid UTF-8 was found. Decode supported encodings before calling.
    Binary,
    TooLarge,
    Text(Diff),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Diff {
    pub left_lines: usize,
    pub right_lines: usize,
    /// Sorted, non-overlapping changes in source order.
    pub changes: Vec<Change>,
    /// The edit or byte budget was exceeded. The middle is a single lossless
    /// replacement, not necessarily the shortest sequence of edits.
    pub coarse: bool,
}

impl Diff {
    /// Map an unchanged line. Changed and out-of-bounds lines have no exact match.
    pub fn right_line(&self, left: usize) -> Option<usize> {
        self.map(left, self.left_lines, |c| (&c.left.lines, &c.right.lines))
    }

    pub fn left_line(&self, right: usize) -> Option<usize> {
        self.map(right, self.right_lines, |c| (&c.right.lines, &c.left.lines))
    }

    fn map(
        &self,
        line: usize,
        count: usize,
        sides: impl Fn(&Change) -> (&Range<usize>, &Range<usize>),
    ) -> Option<usize> {
        if line >= count {
            return None;
        }
        let pos = self.changes.partition_point(|c| sides(c).0.start <= line);
        if pos == 0 {
            return Some(line);
        }
        let (from, to) = sides(&self.changes[pos - 1]);
        line.checked_sub(from.end).map(|delta| to.end + delta)
    }
}

struct Lines<'a> {
    text: &'a [u8],
    starts: Vec<u32>,
}

impl<'a> Lines<'a> {
    fn scan(text: &'a [u8], cancel: &Cancellation) -> Result<Option<Self>> {
        let mut starts = vec![0];
        // A CRLF is one terminator even across chunks. No phantom final line.
        for (i, chunk) in text.chunks(65536).enumerate() {
            cancel.check()?;
            for offset in memchr::memchr2_iter(b'\n', b'\r', chunk) {
                let at = i * 65536 + offset;
                if text[at] == b'\r' && text.get(at + 1) == Some(&b'\n') {
                    continue;
                }
                if starts.len() > MAX_LINES {
                    return Ok(None);
                }
                starts.push((at + 1) as u32);
            }
        }
        if starts.last().copied() != Some(text.len() as u32) {
            if starts.len() > MAX_LINES {
                return Ok(None);
            }
            starts.push(text.len() as u32);
        }
        Ok(Some(Self { text, starts }))
    }

    fn len(&self) -> usize {
        self.starts.len() - 1
    }
    fn span(&self, lines: Range<usize>) -> Span {
        Span {
            bytes: self.starts[lines.start] as usize..self.starts[lines.end] as usize,
            lines,
        }
    }
    fn line(&self, i: usize) -> &[u8] {
        &self.text[self.starts[i] as usize..self.starts[i + 1] as usize]
    }
}

/// Compare two immutable snapshots. Cancellation never returns a partial diff.
pub fn compare(left: &[u8], right: &[u8], cancel: &Cancellation) -> Result<Comparison> {
    cancel.check()?;
    for text in [left, right] {
        if text.len() > MAX_BYTES {
            return Ok(Comparison::TooLarge);
        }
        if memchr::memchr(0, text).is_some() || std::str::from_utf8(text).is_err() {
            return Ok(Comparison::Binary);
        }
        cancel.check()?;
    }
    let Some(a) = Lines::scan(left, cancel)? else {
        return Ok(Comparison::TooLarge);
    };
    let Some(b) = Lines::scan(right, cancel)? else {
        return Ok(Comparison::TooLarge);
    };
    let mut start = 0;
    let (mut x, mut y) = (a.len(), b.len());
    while start < x.min(y) && a.line(start) == b.line(start) {
        cancel.check()?;
        start += 1;
    }
    while x > start && y > start && a.line(x - 1) == b.line(y - 1) {
        cancel.check()?;
        x -= 1;
        y -= 1;
    }
    let mut diff = Diff {
        left_lines: a.len(),
        right_lines: b.len(),
        changes: vec![],
        coarse: false,
    };
    if start < x || start < y {
        let edits = if x == start || y == start {
            Some(vec![(start..x, start..y)])
        } else {
            shortest(&a, &b, start, x, y, cancel)?
        };
        diff.coarse = edits.is_none();
        for (l, r) in edits.unwrap_or_else(|| vec![(start..x, start..y)]) {
            diff.changes.push(Change {
                left: a.span(l),
                right: b.span(r),
            });
        }
    }
    cancel.check()?;
    Ok(Comparison::Text(diff))
}

type Edit = (Range<usize>, Range<usize>);

// Myers frontier, indexed by number of deletions j at edit distance d.
// y = x + (d-j) - j. Reuse the same tie break when retracing a repeated line.
fn deletion(prev: &[u32], j: usize) -> bool {
    j > 0 && (j == prev.len() || prev[j - 1] >= prev[j])
}

fn shortest(
    a: &Lines<'_>,
    b: &Lines<'_>,
    start: usize,
    end_a: usize,
    end_b: usize,
    cancel: &Cancellation,
) -> Result<Option<Vec<Edit>>> {
    let mut trace = vec![vec![start as u32]];
    let mut budget = MAX_PROBE_BYTES;
    for d in 1..=MAX_EDITS {
        cancel.check()?;
        let prev = &trace[d - 1];
        let mut row = Vec::with_capacity(d + 1);
        for j in 0..=d {
            let mut x = if deletion(prev, j) {
                prev[j - 1] as usize + 1
            } else {
                prev[j] as usize
            };
            let mut y = x + d - 2 * j;
            while x < end_a && y < end_b {
                cancel.check()?;
                let (l, r) = (a.line(x), b.line(y));
                if l.len() != r.len() {
                    break;
                }
                let Some(rest) = budget.checked_sub(l.len()) else {
                    return Ok(None);
                };
                budget = rest;
                if l != r {
                    break;
                }
                x += 1;
                y += 1;
            }
            if x == end_a && y == end_b {
                return Ok(Some(retrace(&trace, j)));
            }
            row.push(x as u32);
        }
        trace.push(row);
    }
    Ok(None)
}

fn retrace(trace: &[Vec<u32>], mut j: usize) -> Vec<Edit> {
    let mut edits: Vec<Edit> = Vec::new();
    for (d, prev) in trace.iter().enumerate().rev() {
        let del = usize::from(deletion(prev, j));
        j -= del;
        let x = prev[j] as usize;
        let y = x + d - 2 * j;
        let (ex, ey) = (x + del, y + 1 - del);
        if let Some((l, r)) = edits
            .last_mut()
            .filter(|(l, r)| (l.start, r.start) == (ex, ey))
        {
            l.start = x;
            r.start = y;
        } else {
            edits.push((x..ex, y..ey));
        }
    }
    edits.reverse();
    edits
}
