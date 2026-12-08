use futures_lite::future::block_on;
use rove_base::{Cancellation, Line, Span};
use rove_buffer::{RopeText, TextSource};
use rove_syntax::{highlight::TreeSitterSyntax, SyntaxService, SyntaxSnapshot};
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Duration};

fn emit(snapshot: &dyn SyntaxSnapshot, line_count: u64, stage: &str) {
    let folds = snapshot.folds();
    let mut fold_hash = Sha256::new();
    for fold in &*folds {
        fold_hash.update(format!("{:?}\n", fold));
    }
    let mut token_hash = Sha256::new();
    let mut count = 0;
    for line in 0..line_count {
        let tokens = snapshot.tokens(Line(line)).unwrap();
        token_hash.update(line.to_le_bytes());
        count += tokens.len();
        for token in &*tokens {
            token_hash.update(format!("{:?}\n", token));
        }
    }
    assert!(folds.len() > 1000);
    assert!(count > 100);
    println!(
        "{stage} folds={} fold_sha={:x} tokens={} token_sha={:x}",
        folds.len(),
        fold_hash.finalize(),
        count,
        token_hash.finalize(),
    );
}

fn main() {
    let path = std::env::args_os().nth(1).expect("expected sample path");
    let source = fs::read_to_string(path).unwrap();
    assert_eq!(source.len(), 1_000_000);
    let line_count = source.split('\n').count() as u64;
    let text: Arc<dyn TextSource> = Arc::new(RopeText::from_text(&source));
    let service = TreeSitterSyntax::default().with_refresh_budget(Duration::from_secs(30));
    let document = service.document();
    let viewport = document.with_visible(Span::new(Line(0), Line(50)).unwrap());
    let visible = block_on(viewport.analyze(text.clone(), "csharp".into(), Cancellation::default())).unwrap();
    assert!(visible.snapshot.tokens(Line(150)).unwrap().is_empty());
    emit(visible.snapshot.as_ref(), 50, "visible");
    let full = block_on(document.analyze(text, "csharp".into(), Cancellation::default())).unwrap();
    emit(full.snapshot.as_ref(), line_count, "full");
}

