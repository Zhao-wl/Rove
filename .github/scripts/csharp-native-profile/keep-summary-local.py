"""Keep the node summary local while visiting its immutable children."""
from pathlib import Path
import sys

path = Path(sys.argv[1])
source = path.read_text()
start = source.index("void ts_subtree_summarize_children(")
end = source.index("// Create a new parent node", start)
function = source[start:end]
boundary = "\n  self.ptr->lookahead_bytes = "
loop, remainder = function.split(boundary, 1)

fields = {
    "named_child_count": ("uint32_t", "0"),
    "visible_child_count": ("uint32_t", "0"),
    "visible_descendant_count": ("uint32_t", "0"),
    "error_cost": ("uint32_t", "0"),
    "dynamic_precedence": ("int32_t", "0"),
    "has_external_tokens": ("bool", "false"),
    "has_external_scanner_state_change": ("bool", "false"),
    "depends_on_column": ("bool", "false"),
}

assignments = []
for name, (kind, value) in fields.items():
    initializer = f"self.ptr->{name} = {value};"
    assert loop.count(initializer) == 1, name
    loop = loop.replace(initializer, f"{kind} {name} = {value};", 1)
    loop = loop.replace(f"self.ptr->{name}", name)
    assignments.append(f"  self.ptr->{name} = {name};\n")
assert loop.endswith("  }\n")
loop = loop + "\n" + "".join(assignments)
path.write_text(source[:start] + loop + boundary + remainder + source[end:], newline="\n")
