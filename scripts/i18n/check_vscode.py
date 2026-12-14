"""Check the VS Code 1.145.2 samples against resources/app/out/nls.metadata.json."""
import json
from pathlib import Path
import sys

root = Path(__file__).resolve().parents[2]
source = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8-sig"))
english = json.loads((root / "crates/rove-i18n/en.json").read_text(encoding="utf-8"))
samples = Path(__file__).with_name("vscode-1.145.2.json")
rows = json.loads(samples.read_text(encoding="utf-8"))
for rove, (module, key, expected) in rows.items():
    keys = [k["key"] if isinstance(k, dict) else k for k in source["keys"][module]]
    actual = source["messages"][module][keys.index(key)]
    if actual != expected or english.get(rove) != actual:
        sys.exit(f"{rove}: expected {expected!r}, source {actual!r}, Rove {english.get(rove)!r}")
print(f"VS Code 1.145.2: {len(rows)} exact matches")
