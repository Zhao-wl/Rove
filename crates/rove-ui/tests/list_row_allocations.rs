//! #348: measure row label construction without creating an OS window.
mod list_support;

use gpui::{SharedString, StyledText};
use rove_ui::{
    list_widget::{
        tree::RowKind,
        view::{highlighted_label, ListColors, RowContext},
    },
    lists::{ItemId, Row},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    sync::Arc,
};

thread_local! {
    static ACTIVE_COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountAllocations;

#[global_allocator]
static ALLOCATOR: CountAllocations = CountAllocations;

unsafe impl GlobalAlloc for CountAllocations {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ACTIVE_COUNT.try_with(|count| {
            if let Some(n) = count.get() {
                count.set(Some(n + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn count_allocations(make: impl Fn() -> StyledText, rounds: usize) -> usize {
    drop(black_box(make()));
    ACTIVE_COUNT.with(|count| count.set(Some(0)));
    for _ in 0..rounds {
        drop(black_box(make()));
    }
    ACTIVE_COUNT.with(|count| count.replace(None).unwrap())
}

#[test]
fn highlighted_labels_reuse_the_row_text_allocation() {
    let (theme, strings) = list_support::theme_and_strings();
    let colors = ListColors::resolve(theme.as_ref());
    let row = Row {
        id: ItemId("csharp:1".into()),
        label: Arc::from("Assets/角色控制器.cs"),
        detail: None,
        depth: 2,
        expandable: false,
        expanded: false,
        disabled: false,
    };
    let ctx = RowContext {
        index: 0,
        row: &row,
        kind: RowKind::Item,
        focused: false,
        selected: false,
        hovered: false,
        list_focused: false,
        highlights: Vec::new(),
        find_open: false,
        indent: 0.0,
        is_tree: true,
        separator: None,
        colors: &colors,
        strings: strings.as_ref(),
        loading_text: None,
    };
    let rounds = 256;
    let old = count_allocations(
        || {
            StyledText::new(SharedString::from(black_box(&row.label).to_string()))
                .with_highlights([])
        },
        rounds,
    );
    let shared = count_allocations(|| highlighted_label(black_box(&ctx)), rounds);
    assert!(
        old >= shared + rounds,
        "old={old} shared={shared} rows={rounds}"
    );
    println!("LIST_ROW_ALLOCATIONS old={old} shared={shared} rows={rounds}");
}
