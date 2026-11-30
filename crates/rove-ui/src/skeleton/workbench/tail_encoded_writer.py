"""Write 1,000 encoded log lines per second in batches visible to the Windows watcher."""
import sys
import time
from pathlib import Path


def main():
    path, encoding, ready = sys.argv[1:]
    batch = ("日志测试行 ABC\r\n" * 50).encode(encoding)
    with open(path, "ab", buffering=0) as log:
        Path(ready).touch()
        if sys.stdin.buffer.read(1) != b"G":
            raise RuntimeError("writer did not receive its start signal")
        start = time.monotonic()
        for index in range(200):
            log.write(batch)
            time.sleep(max(0, start + (index + 1) * 0.05 - time.monotonic()))
    print(f"lines=10000 raw_bytes={200 * len(batch)}")


if __name__ == "__main__":
    main()
