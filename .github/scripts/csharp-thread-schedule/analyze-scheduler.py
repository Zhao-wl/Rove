"""Align measured C# parse intervals with benchmark-only ETW events."""
from bisect import bisect_left, bisect_right
import csv
import json
from pathlib import Path
import statistics
import sys


def parse_log(path):
    rows = None
    batches = []
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        if line.startswith("ROVE_PART_BATCH "):
            length, workers, count, queued, joined, assembled, hz = map(int, line.split()[1:])
            assert length == 1_000_000 and 2 <= workers <= 16
            assert 2 <= count <= 8 * workers and 0 < queued <= joined <= assembled and hz > 0
            rows = []
            batches.append((count, assembled / 1e6, hz, rows))
        elif line.startswith("ROVE_PART_STAGE "):
            (lo, hi, tid, begun, parsed, valid, colored, folded, parse_cycles, _, _, _, _,
             _, parse_qpc, parsed_qpc) = map(int, line.split()[1:])
            assert rows is not None and begun < parsed <= valid <= colored <= folded
            assert tid > 0 and parse_cycles > 0 and parse_qpc < parsed_qpc
            rows.append((lo, hi, tid, begun, parsed, folded, parse_cycles, parse_qpc, parsed_qpc))
    assert len(batches) >= 20
    for count, _, _, rows in batches:
        assert len(rows) == count and rows[0][0] == 0 and rows[-1][1] == 1_000_000
        assert all(a[1] == b[0] for a, b in zip(rows, rows[1:]))
    return batches


def build_timelines(path):
    sessions = {}
    with path.open(encoding="utf-8-sig", newline="") as file:
        for row in csv.DictReader(file):
            tid = int(row["tid"])
            qpc = int(row["qpc"])
            kind = row["kind"]
            state = int(row["state"])
            assert qpc > 0 and tid > 0 and kind in ("S", "E", "I", "O", "R")
            sessions.setdefault(tid, []).append((qpc, kind, state))
    timelines = {}
    for tid, rows in sessions.items():
        priority = "SORIE"
        rows.sort(key=lambda r: (r[0], priority.index(r[1])))
        transitions = [row for row in rows if row[1] in "IO"]
        starts = [row[0] for row in rows if row[1] == "S"]
        ends = [row[0] for row in rows if row[1] == "E"]
        ready = [row[0] for row in rows if row[1] == "R"]
        timelines[tid] = (transitions, [row[0] for row in transitions], starts, ends, ready)
    return timelines


def measure(row, trace, hz):
    _, _, _, begun, parsed, _, _, start, end = row
    if trace is None:
        return None, "absent_thread"
    transitions, transition_qpc, starts, ends, ready = trace
    lifetime = bisect_right(starts, start)
    if not lifetime or bisect_left(ends, end) >= len(ends):
        return None, "missing_lifecycle"
    if bisect_right(ends, start) != lifetime - 1 or bisect_left(starts, end) != lifetime:
        return None, "lifetime_overlap"
    left = bisect_right(transition_qpc, start) - 1
    right = bisect_right(transition_qpc, end)
    if left < 0 or transitions[left][1] != "I" or transitions[right - 1][1] != "I":
        return None, "sample_edges_off_cpu"
    width = (end - start) * (1000 / hz)
    if abs((parsed - begun) / 1e6 - width) > 0.10:
        return None, "clock_bracket"
    inside = transitions[left + 1:right]
    if len(inside) % 2:
        return None, "unpaired_transition"
    partition = {"ready": 0, "blocked": 0, "other": 0}
    for leaving, returning in zip(inside[::2], inside[1::2], strict=True):
        begin, switch_out, state = leaving
        finish, switch_in, _ = returning
        if switch_out != "O" or switch_in != "I" or begin > finish:
            return None, "unpaired_transition"
        delay = finish - begin
        if state in (1, 3, 7):
            partition["ready"] += delay
        elif state == 5:
            index = bisect_left(ready, begin)
            if index < len(ready) and ready[index] <= finish:
                partition["blocked"] += ready[index] - begin
                partition["ready"] += finish - ready[index]
            else:
                partition["other"] += delay
        else:
            partition["other"] += delay
    off = sum(partition.values()) * 1000 / hz
    return {
        "wallMs": width, "offCpuMs": off, "guestOnCpuMs": width - off,
        "readyMs": partition["ready"] * 1000 / hz, "blockedMs": partition["blocked"] * 1000 / hz,
        "unclassifiedMs": partition["other"] * 1000 / hz, "switchOutCount": len(inside) // 2,
    }, ""


def medians(rows):
    if not rows:
        return None
    return {key: statistics.median(row[key] for row in rows) for key in rows[0] if key != "batch"}


def main(args):
    mode, log_path, *paths = args
    batches = parse_log(Path(log_path))
    tids = {row[2] for _, _, _, rows in batches for row in rows}
    if mode == "ids":
        Path(paths[0]).write_text("".join(f"{tid}\n" for tid in sorted(tids)), encoding="ascii")
        return
    assert mode == "analyze"
    events, meta, output = map(Path, paths)
    clocks = json.loads(meta.read_text(encoding="utf-8-sig"))
    assert clocks["clockType"] == 1 and not clocks["eventsLost"] and not clocks["buffersLost"]
    assert not clocks["schemaErrors"] and clocks["targetThreads"] == len(tids)
    traces = build_timelines(events)
    invalid = {}
    accepted = []
    part_count = kept = 0
    for batch, (_, assembled, hz, parts) in enumerate(batches):
        assert hz == clocks["frequency"]
        critical = max(parts, key=lambda row: row[5])[2]
        critical_parts = []
        critical_complete = True
        for row in parts:
            part_count += 1
            timing, reason = measure(row, traces.get(row[2]), hz)
            if timing is None:
                invalid[reason] = invalid.get(reason, 0) + 1
                if row[2] == critical:
                    critical_complete = False
                continue
            kept += 1
            if row[2] == critical:
                critical_parts.append(timing)
        if critical_complete:
            assert critical_parts
            result = {key: sum(item[key] for item in critical_parts) for key in critical_parts[0]}
            result.update(batch=batch, throughAssemblyMs=assembled)
            accepted.append(result)
    assert len(accepted) >= 20 and kept / part_count >= 0.95, (len(accepted), kept, part_count, invalid)
    normal = [row for row in accepted if row["throughAssemblyMs"] < 50]
    slow = [row for row in accepted if row["throughAssemblyMs"] >= 50]
    result = {
        "batches": len(batches), "acceptedBatches": len(accepted),
        "parts": part_count, "acceptedParts": kept, "rejectedPartReasons": invalid,
        "normalBatches": len(normal), "slowBatches": len(slow),
        "medianAll": medians(accepted), "medianNormal": medians(normal), "medianSlow": medians(slow),
        "rows": accepted,
    }
    output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({key: value for key, value in result.items() if key != "rows"}))


if __name__ == "__main__":
    main(sys.argv[1:])
