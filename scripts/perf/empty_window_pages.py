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
        anonymous_allocations = Counter()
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
            if key == ('mapped', 'unnamed mapped'):
                anonymous_allocations[region.allocation_base] += 1
            if page & (1 << 8):
                shareable[key] += 1
        if not flags:
            raise RuntimeError('Process working-set snapshot is empty')
        return {'pages': len(flags), 'pageBytes': mmap.PAGESIZE,
                'anonymousMappingPages': sorted(anonymous_allocations.values(), reverse=True),
                'allocations': [{'kind': kind, 'name': name, 'pages': n,
                                 'shareableFlagPages': shareable[kind, name]}
                                for (kind, name), n in count.most_common()]}
    finally:
        close(handle)


user32 = c.WinDLL('user32', use_last_error=True)
rect_pointer = c.POINTER(w.RECT)
get_client = bind(user32, 'GetClientRect', w.BOOL, w.HWND, rect_pointer)
get_window = bind(user32, 'GetWindowRect', w.BOOL, w.HWND, rect_pointer)
is_visible = bind(user32, 'IsWindowVisible', w.BOOL, w.HWND)
window_pid = bind(user32, 'GetWindowThreadProcessId', w.DWORD, w.HWND, c.POINTER(w.DWORD))
set_position = bind(user32, 'SetWindowPos', w.BOOL, w.HWND, w.HWND, c.c_int, c.c_int,
                    c.c_int, c.c_int, w.UINT)
dpi_context = bind(user32, 'SetThreadDpiAwarenessContext', c.c_void_p, c.c_void_p)
dpi_for_window = bind(user32, 'GetDpiForWindow', w.UINT, w.HWND)
enum_callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
enum_windows = bind(user32, 'EnumWindows', w.BOOL, enum_callback, w.LPARAM)


def dimensions(call, hwnd):
    rectangle = w.RECT()
    if not call(hwnd, c.byref(rectangle)):
        raise c.WinError(c.get_last_error())
    return rectangle.right - rectangle.left, rectangle.bottom - rectangle.top


def owned_window(pid):
    matches = []

    @enum_callback
    def visit(hwnd, _):
        owner = w.DWORD()
        window_pid(hwnd, c.byref(owner))
        if owner.value == pid and is_visible(hwnd):
            width, height = dimensions(get_client, hwnd)
            if width > 0 and height > 0:
                matches.append(hwnd)
        return True

    if not enum_windows(visit, 0) or len(matches) != 1:
        raise RuntimeError(f'Expected one visible candidate window, got {len(matches)}')
    return matches[0]


def size_snapshots(child, exe):
    if os.environ.get('GITHUB_ACTIONS') != 'true':
        raise RuntimeError('The window-sizing diagnostic must run on the separate hosted runner')
    before = dpi_context(c.c_void_p(-4))  # Per-monitor-aware v2 in the observer thread.
    if not before:
        raise c.WinError(c.get_last_error())
    try:
        hwnd = owned_window(child.pid)
        initial_client = dimensions(get_client, hwnd)
        initial_outer = dimensions(get_window, hwnd)
        border = tuple(outer - client for outer, client in zip(initial_outer, initial_client))
        states = [('default', None)]
        for name, scale in [('70-percent', 0.70), ('55-percent', 0.55)]:
            inner = tuple(round(length * scale) for length in initial_client)
            outer = tuple(length + frame for length, frame in zip(inner, border))
            states.append((name, outer))
        states.append(('restored', initial_outer))

        reports = []
        for name, requested in states:
            if requested is not None:
                owner = w.DWORD()
                window_pid(hwnd, c.byref(owner))
                if child.poll() is not None or owner.value != child.pid:
                    raise RuntimeError('Candidate window ownership changed')
                flags = 0x0002 | 0x0004 | 0x0010 | 0x4000  # No move, z-order, activation; async.
                if not set_position(hwnd, None, 0, 0, *requested, flags):
                    raise c.WinError(c.get_last_error())
                time.sleep(2)
            client = dimensions(get_client, hwnd)
            reports.append({'state': name, 'requestedOuterSize': requested, 'clientSize': client,
                            'clientPixels': client[0] * client[1], 'dpi': dpi_for_window(hwnd),
                            **snapshot(child.pid, exe)})
        return reports
    finally:
        dpi_context(before)

def measure(exe, resize=False):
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
                if resize:
                    return {'firstFrame': first, 'interactive': interactive, 'sizes': size_snapshots(child, exe)}
                return {'firstFrame': first, 'interactive': interactive, **snapshot(child.pid, exe)}
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == '__main__':
    if c.sizeof(c.c_void_p) != 8 or c.sizeof(MemoryRegion) != 48 or mmap.PAGESIZE != 4096:
        raise RuntimeError('Expected native 64-bit Windows with 4 KiB pages')
    target = Path(sys.argv[1]).resolve(strict=True)
    report = measure(target, resize='--sizes' in sys.argv[3:])
    with Path(sys.argv[2]).open('x', encoding='utf-8') as file:
        json.dump(report, file, indent=2)
        file.write('\n')
