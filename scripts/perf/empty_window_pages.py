"""Attribute a diagnostic Rove child's resident pages on a hosted Windows runner."""

import ctypes as c
import ctypes.wintypes as w
import json
import mmap
import ntpath
import os
import queue
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from pathlib import Path


class MemoryRegion(c.Structure):
    _fields_ = [
        ('base', c.c_void_p), ('allocation_base', c.c_void_p), ('allocation_protect', w.DWORD),
        ('partition', w.WORD), ('region_size', c.c_size_t), ('state', w.DWORD),
        ('protect', w.DWORD), ('kind', w.DWORD),
    ]


kernel = c.WinDLL('kernel32', use_last_error=True)
psapi = c.WinDLL('psapi', use_last_error=True)


def bind(library, name, result, *args):
    call = getattr(library, name)
    call.restype, call.argtypes = result, args
    return call


open_process = bind(kernel, 'OpenProcess', w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
close = bind(kernel, 'CloseHandle', w.BOOL, w.HANDLE)
query_set = bind(psapi, 'QueryWorkingSet', w.BOOL, w.HANDLE, c.c_void_p, w.DWORD)
virtual_query = bind(kernel, 'VirtualQueryEx', c.c_size_t, w.HANDLE, c.c_void_p,
                     c.POINTER(MemoryRegion), c.c_size_t)
mapped_name = bind(psapi, 'GetMappedFileNameW', w.DWORD, w.HANDLE, c.c_void_p, w.LPWSTR, w.DWORD)


def resident_flags(handle):
    capacity = 32_768
    while capacity <= 2**20:
        pages = (c.c_size_t * capacity)()
        if query_set(handle, pages, c.sizeof(pages)):
            return sorted(pages[1 : pages[0] + 1], key=lambda flags: flags >> 12)
        if c.get_last_error() != 24:  # ERROR_BAD_LENGTH
            raise c.WinError(c.get_last_error())
        capacity = max(capacity * 2, pages[0] + 1)
    raise RuntimeError('Working set exceeds diagnostic buffer limit')


def executable_sections(exe):
    data = exe.read_bytes()
    pe = struct.unpack_from('<I', data, 0x3C)[0]
    if data[:2] != b'MZ' or data[pe : pe + 4] != b'PE\0\0':
        raise RuntimeError('Expected a PE executable')
    count = struct.unpack_from('<H', data, pe + 6)[0]
    opt = struct.unpack_from('<H', data, pe + 20)[0]
    first = pe + 24 + opt
    sections = []
    for index in range(count):
        offset = first + 40 * index
        name = data[offset : offset + 8].split(b'\0', 1)[0].decode('ascii')
        size, address, raw_size = struct.unpack_from('<III', data, offset + 8)
        span = ((max(size, raw_size) + mmap.PAGESIZE - 1) // mmap.PAGESIZE) * mmap.PAGESIZE
        sections.append((address, address + span, name))
    return sections


def label_page(handle, address, region, identities, sections, exe_name):
    kinds = {0x1000000: 'image', 0x40000: 'mapped', 0x20000: 'private'}
    kind = kinds.get(region.kind, 'unattributed')
    if kind not in {'image', 'mapped'}:
        return kind, kind
    anchor = region.allocation_base
    name = identities.get(anchor)
    if name is None:
        buffer = c.create_unicode_buffer(32768)
        n = mapped_name(handle, address, buffer, len(buffer))
        name = ntpath.basename(buffer.value[:n]).lower() if n else f'unnamed {kind}'
        identities[anchor] = name
    if kind == 'image' and name == exe_name:
        offset = address - anchor
        section = next((label for start, end, label in sections if start <= offset < end), 'headers')
        return kind, f'{name}:{section}'
    return kind, name


def snapshot(pid, exe):
    handle = open_process(0x0400 | 0x0010, False, pid)
    if not handle:
        raise c.WinError(c.get_last_error())
    try:
        flags = resident_flags(handle)
        sections = executable_sections(exe)
        region = MemoryRegion()
        identities = {}
        end = 0
        count = Counter()
        shareable = Counter()
        for page in flags:
            address = (page >> 12) * mmap.PAGESIZE
            if address >= end:
                size = virtual_query(handle, address, c.byref(region), c.sizeof(region))
                if not size or not region.base or not region.allocation_base:
                    count['unattributed', 'unattributed'] += 1
                    end = 0
                    continue
                end = region.base + region.region_size
            key = label_page(handle, address, region, identities, sections, exe.name.lower())
            count[key] += 1
            if page & (1 << 8):
                shareable[key] += 1
        if not flags:
            raise RuntimeError('Process working-set snapshot is empty')
        return {'pages': len(flags), 'pageBytes': mmap.PAGESIZE,
                'allocations': [{'kind': kind, 'name': name, 'pages': n,
                                 'shareableFlagPages': shareable[kind, name]}
                                for (kind, name), n in count.most_common()]}
    finally:
        close(handle)


def measure(exe):
    with tempfile.TemporaryDirectory(prefix='rove-window-residency-') as directory:
        user = Path(directory)
        (user / 'settings.json').write_text('{"rove.update.mode": "none"}\n', encoding='utf-8')
        events = queue.Queue()
        args = [str(exe), '--vscode-user-dir', str(user)]
        env = {**os.environ, 'ROVE_STARTUP_PROBE': '1'}
        with subprocess.Popen(args, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True, encoding='utf-8',
                              errors='replace') as child:
            def read_markers():
                for line in child.stdout:
                    if line.startswith(('FIRSTFRAME_SINCE_PROCESS_MS ', 'INTERACTIVE_SINCE_PROCESS_MS ')):
                        events.put(line.strip())
                events.put(None)

            threading.Thread(target=read_markers, daemon=True).start()
            try:
                first = events.get(timeout=30)
                if first is None or not first.startswith('FIRSTFRAME_SINCE_PROCESS_MS '):
                    raise RuntimeError('Missing first-frame marker')
                try:
                    interactive = events.get(timeout=10)
                except queue.Empty:
                    interactive = None
                time.sleep(2)
                if child.poll() is not None:
                    raise RuntimeError('Empty window exited before attribution')
                return {'firstFrame': first, 'interactive': interactive, **snapshot(child.pid, exe)}
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == '__main__':
    if c.sizeof(c.c_void_p) != 8 or c.sizeof(MemoryRegion) != 48 or mmap.PAGESIZE != 4096:
        raise RuntimeError('Expected native 64-bit Windows with 4 KiB pages')
    target = Path(sys.argv[1]).resolve(strict=True)
    report = measure(target)
    with Path(sys.argv[2]).open('x', encoding='utf-8') as file:
        json.dump(report, file, indent=2)
        file.write('\n')
