from pathlib import Path
import shutil
import sys

root = Path(sys.argv[1])
highlight = root / "crates/rove-syntax/src/highlight"
parts = highlight / "csharp_parts.rs"
data = parts.read_text(encoding="utf-8")
old = "    let Some(plan) = plan(text.as_bytes(), &layout, workers * PARTS_PER_WORKER) else {"
new = """    let parts_per_worker = if workers <= 4 { 8 } else { PARTS_PER_WORKER };
    let Some(plan) = plan(text.as_bytes(), &layout, workers * parts_per_worker) else {"""
assert data.count(old) == 1
parts.write_text(data.replace(old, new), encoding="utf-8", newline="\n")
folds = highlight / "folds.rs"
data = folds.read_text(encoding="utf-8")
anchor = "static CSHARP_FOLD_KINDS:"
assert data.count(anchor) == 1
data = data.replace(anchor, "mod fold_walk_probe;\n\n" + anchor)
old = """    work.check()?;
    let mut cursor = root.walk();"""
new = """    if prune_single_line && fold_walk_probe::collect(root, kinds, output, work)? {
        return Ok(true);
    }
    work.check()?;
    let mut cursor = root.walk();"""
assert data.count(old) == 1
folds.write_text(data.replace(old, new), encoding="utf-8", newline="\n")
dest = highlight / "folds/fold_walk_probe.rs"
dest.parent.mkdir(exist_ok=True)
shutil.copyfile(Path(__file__).with_name("fold-walk.rs"), dest)
