from pathlib import Path
import hashlib
import json
import re
import struct
import sys

grammar, header, output = map(Path, sys.argv[1:])
source = grammar.read_text(encoding="utf-8")

def dimension(name):
    return int(re.search(r"^#define " + name + r" (\d+)$", source, re.MULTILINE)[1])

def body(marker):
    left = source.index(marker) + len(marker)
    return source[left:source.index("\n};", left)]

first = dimension("LARGE_STATE_COUNT")
states = dimension("STATE_COUNT")
width = dimension("SYMBOL_COUNT")
assert (first, states, width) == (4096, 8053, 530)

symbols = {name: int(value) for name, value in re.findall(
    r"^\s*(\w+)\s*=\s*(\d+),\s*$", body("enum ts_symbol_identifiers {"), re.MULTILINE,
)}
symbols["ts_builtin_sym_end"] = 0

def number(token):
    if token in symbols:
        return symbols[token]
    macro = re.fullmatch(r"(?:ACTIONS|STATE)\((\d+)\)", token)
    return int(macro[1]) if macro else int(token)

small = body("static const uint16_t ts_small_parse_table[] = {")
chunks = re.split(r"(?m)^[ \t]*\[(\d+)\][ \t]*=[ \t]*(\d+),[ \t]*$", small)
assert not chunks[0].strip()
by_offset = {}
expected_offset = 0
for offset, count, group in zip(chunks[1::3], chunks[2::3], chunks[3::3], strict=True):
    assert int(offset) == expected_offset
    values = [number(tok.strip()) for tok in group.split(",") if tok.strip()]
    at = 0
    row = {}
    for _ in range(int(count)):
        value, symbols_in_group = values[at:at + 2]
        at += 2
        assert 0 < value < 65536 and symbols_in_group > 0
        for symbol in values[at:at + symbols_in_group]:
            assert 0 <= symbol < width and symbol not in row
            row[symbol] = value
        at += symbols_in_group
    assert at == len(values) and row
    by_offset[int(offset)] = row
    expected_offset += at + 1

state_offsets = {int(state): int(offset) for state, offset in re.findall(
    r"\[SMALL_STATE\((\d+)\)\]\s*=\s*(\d+),", body("static const uint32_t ts_small_parse_table_map[] = {"),
)}
assert sorted(state_offsets) == list(range(first, states))
assert set(state_offsets.values()) == set(by_offset)
rows = {state: by_offset[offset] for state, offset in state_offsets.items()}

# Pack sparse rows into one array. The high bits record the owner, so a
# symbol absent from one row cannot see another row's value in the same slot.
occupied = bytearray(width * (len(rows) + 2))
owner_value = {}
bases = [0] * len(rows)
end = 0
hints = {}
for state, row in sorted(rows.items(), key=lambda item: (-len(item[1]), item[0])):
    shape = tuple(sorted(row))
    anchor = shape[0]
    deltas = tuple(symbol - anchor for symbol in shape)
    candidate = max(anchor, hints.get(shape, 0))
    for _ in range(768):
        candidate = occupied.find(b"\0", candidate, end)
        if candidate == -1:
            candidate = max(anchor, end)
            break
        if all(not occupied[candidate + delta] for delta in deltas[1:]):
            break
        candidate += 1
    else:
        candidate = max(anchor, end)
    base = candidate - anchor
    bases[state - first] = base
    for symbol, value in row.items():
        slot = base + symbol
        assert not occupied[slot]
        occupied[slot] = 1
        owner_value[slot] = (state << 16) | value
    end = max(end, candidate + deltas[-1] + 1)
    hints[shape] = candidate + 1

entries = [owner_value.get(at, 0) for at in range(max(bases) + width)]
assert len(entries) >= end
for state, row in rows.items():
    base = bases[state - first]
    for symbol in range(width):
        entry = entries[base + symbol]
        observed = entry & 0xffff if entry >> 16 == state else 0
        assert observed == row.get(symbol, 0)

def c_array(name, values):
    return "const uint32_t " + name + "[] = {\n" + "".join(
        "  " + ", ".join(map(str, values[start:start + 12])) + ",\n"
        for start in range(0, len(values), 12)
    ) + "};\n"

generated = (
    "\n/* Rove's diagnostic packed lookup for the locked C# small parse states. */\n"
    "const uint16_t *const rove_csharp_packed_identity = ts_small_parse_table;\n"
    + c_array("rove_csharp_packed_bases", bases)
    + c_array("rove_csharp_packed_entries", entries)
)
grammar.write_text(source + generated, encoding="utf-8", newline="\n")

language = header.read_text(encoding="utf-8")
signature = """static inline uint16_t ts_language_lookup(
  const TSLanguage *self,
  TSStateId state,
  TSSymbol symbol
) {"""
assert language.count(signature) == 1
generic = signature.replace("ts_language_lookup(", "ts_language_lookup_unpacked(")
language = language.replace(signature, generic)
anchor = "static inline bool ts_language_has_actions("
assert language.count(anchor) == 1
shim = """extern const uint16_t *const rove_csharp_packed_identity;
extern const uint32_t rove_csharp_packed_bases[];
extern const uint32_t rove_csharp_packed_entries[];

static inline uint16_t ts_language_lookup(
  const TSLanguage *self,
  TSStateId state,
  TSSymbol symbol
) {
  if (state >= self->large_state_count && self->small_parse_table == rove_csharp_packed_identity &&
      state < self->state_count && symbol < self->symbol_count) {
    uint32_t base = rove_csharp_packed_bases[state - self->large_state_count];
    uint32_t entry = rove_csharp_packed_entries[base + symbol];
    return (entry >> 16) == state ? (uint16_t)entry : 0;
  }
  return ts_language_lookup_unpacked(self, state, symbol);
}

"""
header.write_text(language.replace(anchor, shim + anchor), encoding="utf-8", newline="\n")
words = bases + entries
data = struct.pack(f"<{len(words)}I", *words)
measure = {
    "smallStates": len(rows), "symbols": width, "originalWords": expected_offset,
    "occupiedSlots": len(owner_value), "allocatedSlots": len(entries),
    "packedBytes": len(data), "checkedLookups": len(rows) * width,
    "packedDataSha256": hashlib.sha256(data).hexdigest(),
}
output.write_text(json.dumps(measure, indent=2) + "\n", encoding="utf-8", newline="\n")
print(json.dumps(measure))
