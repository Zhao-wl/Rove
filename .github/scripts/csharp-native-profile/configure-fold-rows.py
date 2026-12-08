from pathlib import Path
import sys

folder = Path(sys.argv[1])

def change(name, edits):
    path = folder / name
    source = path.read_text(encoding="utf-8")
    for old, new, count in edits:
        assert source.count(old) == count, (name, old, source.count(old))
        source = source.replace(old, new)
    path.write_text(source, encoding="utf-8", newline="\n")

change("rows.rs", [
    ("use tree_sitter::{InputEdit, Tree};", "use tree_sitter::{InputEdit, Point, Tree};", 1),
    ("""        if ranges.len() != count {
            return Ok(None);
        }
        let step = (count / SAMPLES).max(1);
        for row in (0..count).step_by(step).chain(std::iter::once(count - 1)) {
            let line = text.line_range(Line(row as u64))?;
            if line.start().0 as usize != ranges[row].start
                || line.end().0 as usize != ranges[row].end
            {
                return Ok(None);
            }
        }
        Ok(Some(Self(ranges.into())))""", """        if !Self::match_table(&ranges, text, count)? {
            return Ok(None);
        }
        Ok(Some(Self(ranges.into())))
    }

    /// The C# planner calls this only after excluding lone CR. LF and CRLF
    /// share Tree-sitter's row starts; ends exclude the full terminator.
    pub fn from_lf_bytes(bytes: &[u8]) -> Self {
        let mut start = 0;
        let mut ranges = Vec::with_capacity(bytes.len() / 24 + 1);
        for lf in memchr::memchr_iter(b'\\n', bytes) {
            let crlf = lf > start && bytes[lf - 1] == b'\\r';
            ranges.push(start..lf - usize::from(crlf));
            start = lf + 1;
        }
        ranges.push(start..bytes.len());
        Self(ranges.into())
    }

    pub fn point_at(&self, offset: usize) -> Point {
        let row = self.row_at(offset);
        Point::new(row, offset - self.0[row].start)
    }

    pub fn matches(&self, text: &dyn TextSource, count: usize) -> Result<bool> {
        Self::match_table(&self.0, text, count)
    }

    fn match_table(ranges: &[Range<usize>], text: &dyn TextSource, count: usize) -> Result<bool> {
        if count == 0 || ranges.len() != count {
            return Ok(false);
        }
        let step = (count / SAMPLES).max(1);
        for row in (0..count).step_by(step).chain(std::iter::once(count - 1)) {
            let line = text.line_range(Line(row as u64))?;
            if line.start().0 as usize != ranges[row].start
                || line.end().0 as usize != ranges[row].end
            {
                return Ok(false);
            }
        }
        Ok(true)""", 1),
    ("""}

/// Unchanged lines""", """}

/// Fold endpoints cluster within a few rows. Index the row at each 128-byte
/// boundary so each lookup searches only the neighboring rows.
pub(super) struct FoldRowIndex<'a> {
    rows: &'a RowRanges,
    boundaries: Vec<usize>,
}

impl<'a> FoldRowIndex<'a> {
    const BLOCK: usize = 128;

    pub fn new(rows: &'a RowRanges, len: usize) -> Self {
        let blocks = len / Self::BLOCK + 2;
        let mut boundaries = Vec::with_capacity(blocks);
        for (row, range) in rows.0.iter().enumerate().skip(1) {
            let after = range.start.div_ceil(Self::BLOCK);
            if after > boundaries.len() {
                boundaries.resize(after, row - 1);
            }
        }
        boundaries.resize(blocks, rows.len() - 1);
        Self { rows, boundaries }
    }

    pub fn row_at(&self, offset: usize) -> usize {
        let block = (offset / Self::BLOCK).min(self.boundaries.len() - 2);
        let start = self.boundaries[block];
        let end = self.boundaries[block + 1] + 1;
        start + self.rows.0[start..end].partition_point(|range| range.start <= offset) - 1
    }
}

/// Unchanged lines""", 1),
])
with (folder / "rows.rs").open("a", encoding="utf-8", newline="\n") as stream:
    stream.write("""
#[cfg(test)]
mod fused_row_tests {
    use super::*;
    use rove_base::Cancellation;
    use rove_buffer::RopeText;

    #[test]
    fn fused_rows_match_buffer_rows_and_parser_points() {
        for text in ["".to_owned(), "\\r\\n\\r\\n".to_owned(), format!("{}\\r\\n一\\n{}\\r\\n", "x".repeat(125), "y".repeat(264))] {
            let rope = RopeText::from_text(&text);
            let count = text.as_bytes().iter().filter(|&&byte| byte == b'\\n').count() + 1;
            let source = Source::from_str(&text);
            let cancel = Cancellation::default();
            let work = Work { cancel: &cancel, deadline: None };
            let original = RowRanges::new(&rope, &source, count, &work).unwrap();
            let prepared = RowRanges::from_lf_bytes(text.as_bytes());
            assert!(prepared.matches(&rope, count).unwrap());
            assert_eq!(prepared.0, original.0);
            let index = FoldRowIndex::new(&prepared, text.len());
            for offset in 0..=text.len() {
                assert_eq!(index.row_at(offset), original.row_at(offset));
                assert_eq!(prepared.point_at(offset), super::super::advance(Point::default(), &text.as_bytes()[..offset]));
            }
        }
    }

    #[test]
    fn fused_rows_reject_lone_cr_when_the_buffer_has_more_rows() {
        let text = "class A\\r{\\r\\n}\\n";
        let rope = RopeText::from_text(text);
        let prepared = RowRanges::from_lf_bytes(text.as_bytes());
        assert!(!prepared.matches(&rope, 4).unwrap());
    }
}
""")

change("csharp_parts.rs", [
    ("    grammar::{Capture, Grammar, Work},\n    source::Source,", "    grammar::{Capture, Grammar, Work},\n    rows::RowRanges,\n    source::Source,", 1),
    ("    pub(super) folds: Vec<Range<usize>>,", "    pub(super) folds: Vec<Range<usize>>,\n    pub(super) physical_rows: Option<RowRanges>,", 1),
    ("""    let Some(plan) = plan(text.as_bytes(), &layout, workers * parts_per_worker) else {
        return Ok(None);
    };
    if trace {""", """    // Tree-sitter counts LF, whereas RopeText also counts a lone CR.
    let prune_single_line = memchr::memchr_iter(b'\\r', text.as_bytes())
        .all(|offset| text.as_bytes().get(offset + 1) == Some(&b'\\n'));
    static FUSE_ROWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let fuse_rows = *FUSE_ROWS.get_or_init(|| {
        std::env::var("ROVE_CSHARP_ROW_PLAN").as_deref() == Ok("fused")
    });
    let physical_rows = (fuse_rows && prune_single_line && wanted.is_some())
        .then(|| RowRanges::from_lf_bytes(text.as_bytes()));
    let Some(plan) = plan(text.as_bytes(), &layout, workers * parts_per_worker, physical_rows.as_ref()) else {
        return Ok(None);
    };
    if trace {""", 1),
    ("""    let fold_span = 0..len;
    // Tree-sitter counts LF, whereas RopeText also counts a lone CR.
    let prune_single_line = memchr::memchr_iter(b'\\r', text.as_bytes())
        .all(|offset| text.as_bytes().get(offset + 1) == Some(&b'\\n'));""", """    let fold_span = 0..len;""", 1),
    ("            covered,\n            folds,", "            covered,\n            folds,\n            physical_rows,", 1),
    ("fn plan(bytes: &[u8], layout: &Layout, parts: usize) -> Option<Plan> {", "fn plan(bytes: &[u8], layout: &Layout, parts: usize, rows: Option<&RowRanges>) -> Option<Plan> {", 1),
    ("    Some(chunks(bytes, layout.header_end, layout.footer_start, &cuts))", "    Some(chunks(bytes, layout.header_end, layout.footer_start, &cuts, rows))", 1),
    ("fn chunks(bytes: &[u8], header_end: usize, footer_start: usize, cuts: &[usize]) -> Plan {", """fn chunks(
    bytes: &[u8], header_end: usize, footer_start: usize, cuts: &[usize], rows: Option<&RowRanges>,
) -> Plan {""", 1),
    ("""            point = super::advance(point, &bytes[previous..offset]);
            previous = offset;
            (offset, point)""", """            if let Some(rows) = rows {
                (offset, rows.point_at(offset))
            } else {
                point = super::advance(point, &bytes[previous..offset]);
                previous = offset;
                (offset, point)
            }""", 1),
    ("        let plan = chunks(", "        let plan = chunks(", 1),
])
# Retain the existing standalone cutoff test on the original path.
parts = folder / "csharp_parts.rs"
source = parts.read_text(encoding="utf-8")
start = source.index("        let plan = chunks(")
end = source.index("\n        );", start)
arguments = source[start:end].rstrip()
assert arguments.endswith(","), arguments
source = source[:end] + "\n            None," + source[end:]
parts.write_text(source, encoding="utf-8", newline="\n")

change("mod.rs", [
    ("""    let ranges = match edited_ranges {
        Some(ranges) => ranges,
        None => RowRanges::new(text.as_ref(), &source, count.known as usize, work)?,
    };""", """    let prepared = captured.as_mut().and_then(|captures| captures.physical_rows.take());
    let (ranges, used_prepared_rows) = match (edited_ranges, prepared) {
        (Some(ranges), _) => (ranges, false),
        (None, Some(ranges)) if ranges.matches(text.as_ref(), count.known as usize)? => {
            if std::env::var_os("ROVE_TRACE_CSHARP_PLAN").is_some() {
                eprintln!("ROVE_FUSED_ROWS reused");
            }
            (ranges, true)
        }
        _ => (RowRanges::new(text.as_ref(), &source, count.known as usize, work)?, false),
    };""", 1),
    ("    let mut fold_rows = folds::rows_of(nodes, &source, &ranges);", """    let mut fold_rows = if used_prepared_rows {
        let index = rows::FoldRowIndex::new(&ranges, source.len());
        folds::rows_of_with(nodes, &source, &ranges, |offset| index.row_at(offset))
    } else {
        folds::rows_of(nodes, &source, &ranges)
    };""", 1),
])
change("folds.rs", [
    ("""pub(super) fn rows_of(nodes: Vec<Range<usize>>, source: &Source, ranges: &RowRanges) -> Vec<Rows> {
    let mut out""", """pub(super) fn rows_of(nodes: Vec<Range<usize>>, source: &Source, ranges: &RowRanges) -> Vec<Rows> {
    rows_of_with(nodes, source, ranges, |offset| ranges.row_at(offset))
}

pub(super) fn rows_of_with(
    nodes: Vec<Range<usize>>,
    source: &Source,
    ranges: &RowRanges,
    row_at: impl Fn(usize) -> usize,
) -> Vec<Rows> {
    let mut out""", 1),
    ("        let start = ranges.row_at(node.start);\n        let mut last = ranges.row_at(node.end - 1);", "        let start = row_at(node.start);\n        let mut last = row_at(node.end - 1);", 1),
])
