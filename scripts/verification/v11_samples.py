"""Collect local Unity script references for the v1.1 acceptance tests."""
import json
import os
import re
import stat
from pathlib import Path

TARGET = Path(__file__).resolve().parents[2] / "target"


def regular(path):
    info = path.lstat()
    return stat.S_ISREG(info.st_mode) and not getattr(info, "st_file_attributes", 0) & 1024


def collect(root):
    scripts = {}
    assets = []
    for directory, dirs, names in os.walk(root / "Assets"):
        dirs[:] = sorted(
            d for d in dirs
            if not getattr(os.lstat(os.path.join(directory, d)), "st_file_attributes", 0) & 1024
        )
        for name in names:
            if name.endswith(".cs.meta"):
                meta = Path(directory) / name
                script = meta.with_suffix("")
                if not regular(meta) or not script.exists() or not regular(script):
                    continue
                with meta.open("rb") as stream:
                    match = re.search(rb"(?m)^guid: ([a-f0-9]{32})", stream.read(256))
                if match:
                    key = match[1]
                    scripts[key] = None if key in scripts else script.relative_to(root).as_posix()
            elif name.endswith((".asset", ".prefab", ".unity")):
                assets.append(Path(directory) / name)

    samples = []
    for asset in sorted(assets):
        if not regular(asset) or asset.stat().st_size > 131072:
            continue
        for match in re.finditer(rb"m_Script: \{fileID: 11500000, guid: ([a-f0-9]{32})", asset.read_bytes()):
            script = scripts.get(match[1])
            if script:
                samples.append([asset.relative_to(root).as_posix(), match[1].decode(), script])
                break
        if len(samples) >= 250:
            break
    return samples


if __name__ == "__main__":
    TARGET.mkdir(exist_ok=True)
    for size in ("MEDIUM", "LARGE"):
        project = os.getenv("ROVE_TEST_UNITY_" + size)
        if not project or not Path(project).is_dir():
            print(size, "已跳过：工程不存在")
            continue
        samples = collect(Path(project))
        print(size, len(samples), flush=True)
        (TARGET / f"454-{size}.json").write_text(json.dumps(samples), encoding="utf8")
