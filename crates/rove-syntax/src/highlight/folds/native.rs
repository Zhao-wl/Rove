use super::*;
use std::ffi::c_void;
use tree_sitter::{ffi::TSNode, Node};

struct Context<'a, 'work> {
    output: &'a mut Vec<Range<usize>>,
    work: &'a Work<'work>,
}

unsafe extern "C" {
    fn rove_multiline_folds(
        root: TSNode,
        kinds: *const bool,
        kind_count: usize,
        context: *mut c_void,
        emit: extern "C" fn(*mut c_void, u32, u32),
        cancelled: extern "C" fn(*mut c_void) -> bool,
    ) -> i32;
}

extern "C" fn emit(context: *mut c_void, start: u32, end: u32) {
    // The native walker invokes callbacks synchronously with our Context pointer.
    let context = unsafe { &mut *context.cast::<Context<'_, '_>>() };
    context.output.push(start as usize..end as usize);
}

extern "C" fn cancelled(context: *mut c_void) -> bool {
    let context = unsafe { &*context.cast::<Context<'_, '_>>() };
    context.work.cancelled()
}

pub(super) fn collect(
    root: Node<'_>,
    kinds: &[bool],
    output: &mut Vec<Range<usize>>,
    work: &Work<'_>,
) -> Result<bool> {
    work.check()?;
    let before = output.len();
    let mut context = Context { output, work };
    // The tree, symbol table and callback context remain live for the whole call.
    let result = unsafe {
        rove_multiline_folds(
            root.into_raw(),
            kinds.as_ptr(),
            kinds.len(),
            (&mut context as *mut Context<'_, '_>).cast(),
            emit,
            cancelled,
        )
    };
    if result != 0 {
        output.truncate(before);
    }
    work.check()?;
    Ok(result == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::grammar::Grammar;
    use rove_base::Cancellation;

    #[test]
    fn native_matches_the_cursor_for_multiline_ranges() {
        let code = r#"namespace N
{
    class C
    {
        /* comment
           continues */
        const int I = 1;
        int[] data = new int[]
        {
            1, 2,
        };
        C() {}
        int Q
        {
            get { return I; }
        }

        void M()
        {
            switch (Q)
            {
                default:
                    return;
            }
        }
    }
}"#;
        let cancel = Cancellation::default();
        let work = Work {
            cancel: &cancel,
            deadline: None,
        };
        for text in [code.to_owned(), code.replace('\n', "\r\n")] {
            let source = Source::from_str(&text);
            let tree = Grammar::Csharp.parse(&source, None, &work).unwrap();
            assert!(!tree.root_node().has_error());
            let mut expected = Vec::new();
            assert!(super::super::csharp_nodes(
                &tree,
                &(0..text.len()),
                &mut expected,
                &work,
                false
            )
            .unwrap());
            expected.retain(|span| text.as_bytes()[span.clone()].contains(&b'\n'));

            let mut actual = Vec::new();
            assert!(collect(
                tree.root_node(),
                CSHARP_FOLD_KINDS.as_ref().unwrap(),
                &mut actual,
                &work
            )
            .unwrap());
            assert!(actual.len() >= 7);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn native_depth_fallback_discards_partial_ranges() {
        let text = format!(
            "class C {{ void M() {{\n{}{} }} }}",
            "{\n".repeat(150),
            "}\n".repeat(150)
        );
        let source = Source::from_str(&text);
        let cancel = Cancellation::default();
        let work = Work {
            cancel: &cancel,
            deadline: None,
        };
        let tree = Grammar::Csharp.parse(&source, None, &work).unwrap();
        assert!(!tree.root_node().has_error());
        let mut actual = vec![10..11, 20..30];
        assert!(!collect(
            tree.root_node(),
            CSHARP_FOLD_KINDS.as_ref().unwrap(),
            &mut actual,
            &work
        )
        .unwrap());
        assert_eq!(actual, [10..11, 20..30]);
    }
}
