"""Attribute sampled stacks from the single profiled benchmark process."""
from collections import Counter
import ctypes as c
from ctypes import wintypes as win
from functools import cache
import hashlib
import json
from pathlib import Path, PureWindowsPath
import sys


class SymbolInfo(c.Structure):
    _fields_ = [
        ("header_size", win.ULONG), ("type_index", win.ULONG),
        ("reserved", c.c_uint64 * 2), ("index", win.ULONG), ("size", win.ULONG),
        ("module_base", c.c_uint64), ("flags", win.ULONG), ("value", c.c_uint64),
        ("address", c.c_uint64), ("register", win.ULONG), ("scope", win.ULONG),
        ("tag", win.ULONG), ("name_length", win.ULONG), ("name_capacity", win.ULONG),
        ("name", win.WCHAR * 1),
    ]


class SourceLine(c.Structure):
    _fields_ = [
        ("struct_size", win.DWORD), ("key", c.c_void_p),
        ("number", win.DWORD), ("file_name", c.c_void_p),
        ("address", c.c_uint64),
    ]


class BenchSymbols:
    def __init__(self, image):
        self.dll = c.WinDLL("dbghelp", use_last_error=True)
        kernel = c.WinDLL("kernel32", use_last_error=True)
        kernel.GetCurrentProcess.restype = win.HANDLE
        self.handle = kernel.GetCurrentProcess()
        signatures = [
            ("SymInitializeW", win.BOOL, (win.HANDLE, win.LPCWSTR, win.BOOL)),
            ("SymSetOptions", win.DWORD, (win.DWORD,)),
            ("SymLoadModuleExW", c.c_uint64, (
                win.HANDLE, win.HANDLE, win.LPCWSTR, win.LPCWSTR, c.c_uint64,
                win.DWORD, c.c_void_p, win.DWORD,
            )),
            ("SymFromAddrW", win.BOOL, (
                win.HANDLE, c.c_uint64, c.POINTER(c.c_uint64), c.POINTER(SymbolInfo),
            )),
            ("SymGetLineFromAddrW64", win.BOOL, (
                win.HANDLE, c.c_uint64, c.POINTER(win.DWORD), c.POINTER(SourceLine),
            )),
            ("SymCleanup", win.BOOL, (win.HANDLE,)),
        ]
        for name, restype, argtypes in signatures:
            operation = getattr(self.dll, name)
            operation.restype = restype
            operation.argtypes = argtypes
        # Load the PDB eagerly because the first lookup is by sampled address.
        self.dll.SymSetOptions(0x00000002 | 0x00000010 | 0x00000200 | 0x00000400)
        if not self.dll.SymInitializeW(self.handle, str(image.parent), False):
            raise c.WinError(c.get_last_error())
        self.base = self.dll.SymLoadModuleExW(
            self.handle, None, str(image), None, 0x180000000, 0, None, 0,
        )
        if not self.base:
            self.dll.SymCleanup(self.handle)
            raise RuntimeError("Could not load the benchmark image and symbol information.")

    @cache
    def name(self, rva):
        capacity = 2048
        buffer = c.create_string_buffer(c.sizeof(SymbolInfo) + capacity * c.sizeof(win.WCHAR))
        content = c.cast(buffer, c.POINTER(SymbolInfo))
        content.contents.header_size = c.sizeof(SymbolInfo)
        content.contents.name_capacity = capacity
        offset = c.c_uint64()
        if self.dll.SymFromAddrW(self.handle, self.base + rva, c.byref(offset), content):
            return c.wstring_at(
                c.addressof(buffer) + SymbolInfo.name.offset, content.contents.name_length,
            )
        return None

    @cache
    def line(self, rva):
        line = SourceLine()
        line.struct_size = c.sizeof(line)
        offset = win.DWORD()
        if not self.dll.SymGetLineFromAddrW64(
            self.handle, self.base + rva, c.byref(offset), c.byref(line),
        ):
            return None
        if not line.file_name or not line.number or line.address > self.base + rva:
            return None
        parts = PureWindowsPath(c.wstring_at(line.file_name)).parts
        for index, part in enumerate(parts):
            if part.startswith(("tree-sitter-", "libmimalloc-sys-")) or part in ("crates", "xtask"):
                return "/".join(parts[index:]), line.number
        if parts:
            return parts[-1], line.number
        return None

    def close(self):
        self.dll.SymCleanup(self.handle)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def summarize(profile_path, executable, expected_pid):
    profile = json.loads(profile_path.read_bytes())
    libraries = profile["libs"]
    threads = [t for t in profile["threads"] if str(t.get("pid")) == str(expected_pid)]
    if not threads:
        raise ValueError("No imported threads belong to the recorded benchmark PID.")

    leaf_modules = Counter()
    self_count = Counter()
    nearest = Counter()
    inclusive = Counter()
    nearest_and_leaf_module = Counter()
    totals = Counter()
    advance = Counter()
    advance_leaf = Counter()
    thread_counts = []
    symbols = BenchSymbols(executable)
    try:
        for t in threads:
            stack_table = t["stackTable"]
            frames = t["frameTable"]
            functions = t["funcTable"]
            resources = t["resourceTable"]

            @cache
            def frame_location(frame):
                rva = frames["address"][frame]
                resource = functions["resource"][frames["func"][frame]]
                if resource is None or resource < 0:
                    return "(no mapped module)", None
                library_index = resources["lib"][resource]
                if library_index is None or library_index < 0:
                    return "(no mapped module)", None
                module = PureWindowsPath(libraries[library_index]["name"]).name
                is_benchmark = module.casefold() == executable.name.casefold()
                return module, rva if is_benchmark and isinstance(rva, int) and rva >= 0 else None

            @cache
            def frames_in_stack(stack):
                items = []
                while stack is not None and stack >= 0:
                    items.append(frame_location(stack_table["frame"][stack]))
                    stack = stack_table["prefix"][stack]
                return items

            local = Counter()
            samples = t["samples"]
            weights = samples.get("weight")
            for i, stack in enumerate(samples["stack"]):
                if stack is None or stack < 0:
                    continue
                if weights is not None and weights[i] is not None and weights[i] <= 0:
                    continue
                locations = frames_in_stack(stack)
                if not locations:
                    continue
                leaf_module, leaf_rva = locations[0]
                leaf_modules[leaf_module] += 1
                local["stackSamples"] += 1
                image_rvas = [rva for _, rva in locations if rva is not None]
                if not image_rvas:
                    continue
                local["samplesWithBenchmarkFrame"] += 1
                names = [symbols.name(rva) for rva in image_rvas]
                if names[0]:
                    local["samplesWithResolvedNearestBenchmarkFrame"] += 1
                    nearest[names[0]] += 1
                    nearest_and_leaf_module[(leaf_module, names[0])] += 1
                    if names[0] == "ts_parser__advance":
                        advance[image_rvas[0]] += 1
                        if leaf_rva is not None:
                            advance_leaf[leaf_rva] += 1
                    if leaf_rva is not None:
                        local["samplesWithResolvedBenchmarkLeaf"] += 1
                        self_count[names[0]] += 1
                inclusive.update({name for name in names if name})
            if local:
                thread_counts.append(dict(local))
                totals.update(local)
        advance_locations = {rva: symbols.line(rva) for rva in advance}
    finally:
        symbols.close()

    coverage = totals["samplesWithResolvedNearestBenchmarkFrame"] / max(1, totals["samplesWithBenchmarkFrame"])
    if totals["stackSamples"] < 250 or totals["samplesWithBenchmarkFrame"] < 100 or coverage < .7:
        raise ValueError(f"Insufficient PDB-resolved benchmark stacks: {dict(totals)}.")

    def rank(counter, n=40):
        return [{"name": name, "samples": count} for name, count in counter.most_common(n)]

    def source_profile(addresses):
        by_line = Counter()
        for rva, count in addresses.items():
            by_line[advance_locations[rva]] += count
        return {
            "samples": addresses.total(),
            "missingLine": by_line.pop(None, 0),
            "lines": [
                {"file": file, "line": line, "samples": count}
                for (file, line), count in by_line.most_common()
            ],
            "addresses": [
                {"rva": f"0x{rva:x}", "samples": count, "source": advance_locations[rva]}
                for rva, count in addresses.most_common()
            ],
        }

    return {
        "advanceNearestSource": source_profile(advance),
        "advanceLeafSource": source_profile(advance_leaf),
        "targetPid": expected_pid,
        "targetImage": executable.name,
        "targetProfileSha256": sha256(profile_path),
        **totals,
        "threadBreakdown": sorted(thread_counts, key=lambda item: item["stackSamples"], reverse=True),
        "leafModules": rank(leaf_modules),
        "selfSymbolsWhenLeafIsBenchmark": rank(self_count),
        "nearestBenchmarkSymbols": rank(nearest),
        "allNearestBenchmarkSymbols": rank(nearest, n=None),
        "inclusiveBenchmarkSymbols": rank(inclusive),
        "leafModuleAndNearestBenchmarkSymbol": [
            {"leafModule": module, "benchmarkSymbol": label, "samples": count}
            for (module, label), count in nearest_and_leaf_module.most_common(40)
        ],
    }


def main():
    profile, image, pid, output = sys.argv[1:]
    report = summarize(Path(profile), Path(image).resolve(strict=True), int(pid))
    with Path(output).open("x", encoding="utf-8") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")
    print(f"Attributed {report['samplesWithResolvedNearestBenchmarkFrame']} benchmark stacks.")


if __name__ == "__main__":
    main()
