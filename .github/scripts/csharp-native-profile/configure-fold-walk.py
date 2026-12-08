from pathlib import Path
import shutil
import sys

path = Path(sys.argv[1])
source = path.read_text(encoding="utf-8")
use = "static CSHARP_FOLD_KINDS:"
assert source.count(use) == 1
source = source.replace(use, "mod fold_walk_probe;\n\n" + use)
needle = """    work.check()?;
    let mut cursor = root.walk();"""
candidate = """    static DIAGNOSTIC: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    let &(native, trace) = DIAGNOSTIC.get_or_init(|| {
        (
            std::env::var("ROVE_CSHARP_FOLD_WALK").as_deref() == Ok("native"),
            std::env::var_os("ROVE_TRACE_CSHARP_PLAN").is_some(),
        )
    });
    if native && prune_single_line && fold_walk_probe::collect(root, kinds, output, work)? {
        if trace {
            eprintln!("ROVE_NATIVE_FOLD executed");
        }
        return Ok(true);
    }

    work.check()?;
    let mut cursor = root.walk();"""
assert source.count(needle) == 1
path.write_text(source.replace(needle, candidate), encoding="utf-8", newline="\n")
module = path.with_suffix("") / "fold_walk_probe.rs"
module.parent.mkdir(exist_ok=True)
shutil.copyfile(Path(__file__).with_name("fold-walk.rs"), module)
