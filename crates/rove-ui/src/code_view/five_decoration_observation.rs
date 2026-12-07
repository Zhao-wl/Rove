//! Draw-path observations for the isolated M4 native probe. Disabled during measurement.
use super::{decorations::LineDecorations, view::LineEntry, CodeView};
use rove_theme::Color;
use std::{cell::Cell, ops::Range};

#[derive(Default)]
pub(crate) struct Observation {
    pub enabled: bool,
    pub hide_overview: bool,
    pub track_painted_version: bool,
    pub last_painted_version: Option<u64>,
    pub minimap_tiles: Cell<usize>,
    pub sticky_rows: Cell<usize>,
    pub bracket_glyphs: Cell<usize>,
    pub semantic_glyphs: Cell<usize>,
    pub overview_bands: Cell<usize>,
    pub syntax_glyphs: Cell<usize>,
}

impl Observation {
    pub fn begin_paint(&self) {
        if self.enabled {
            self.syntax_glyphs.set(0);
            for cell in self.counters() {
                cell.set(0);
            }
        }
    }

    fn counters(&self) -> [&Cell<usize>; 5] {
        [
            &self.minimap_tiles,
            &self.sticky_rows,
            &self.bracket_glyphs,
            &self.semantic_glyphs,
            &self.overview_bands,
        ]
    }

    pub fn counts(&self) -> [usize; 5] {
        self.counters().map(Cell::get)
    }
}

#[derive(Default)]
pub(super) struct Runs {
    bracket: Vec<(Range<u32>, Color)>,
    semantic: Vec<(Range<u32>, Color)>,
    syntax: Vec<(Range<u32>, Color)>,
}

impl CodeView {
    pub(super) fn five_layer_runs(&self, line: u64, entry: &LineEntry) -> Runs {
        let mut styles = LineDecorations::default();
        self.bracket_pairs
            .borrow()
            .colorize(line, &mut styles.inline);
        let to_display = |runs: &LineDecorations| {
            runs.inline
                .iter()
                .filter_map(|run| {
                    let start = entry.display.display_for_source(run.range.start);
                    let end = entry
                        .display
                        .display_for_source(run.range.end.min(entry.display.rendered_source_len()));
                    (start < end).then_some((start..end, run.style.foreground?))
                })
                .collect()
        };
        let bracket = to_display(&styles);
        styles.inline.clear();
        self.semantic
            .borrow()
            .decorate(line, &entry.source, &mut styles);
        let semantic = to_display(&styles);
        styles.inline.clear();
        self.syntax
            .borrow()
            .styles(line, &entry.source, &mut styles.inline);
        Runs {
            bracket,
            semantic,
            syntax: to_display(&styles),
        }
    }
}

impl Runs {
    pub fn observe(
        &self,
        index: u32,
        actual: Color,
        fade: impl Fn(Color) -> Color,
        result: &Observation,
    ) {
        let matching =
            |(range, color): &(Range<u32>, Color)| range.contains(&index) && fade(*color) == actual;
        if self.bracket.iter().any(matching) {
            result.bracket_glyphs.set(result.bracket_glyphs.get() + 1);
        } else if self.semantic.iter().any(matching) {
            result.semantic_glyphs.set(result.semantic_glyphs.get() + 1);
        } else if self.syntax.iter().any(matching) {
            result.syntax_glyphs.set(result.syntax_glyphs.get() + 1);
        }
    }
}
