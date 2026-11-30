"""Write 1,000 encoded log lines per second in batches visible to the Windows watcher."""
import sys
import time


def main():
    path, encoding = sys.argv[1:]
    batch = ("日志测试行 ABC\r\n" * 50).encode(encoding)
    start = time.monotonic()
    with open(path, "ab", buffering=0) as log:
        for index in range(200):
            log.write(batch)
            time.sleep(max(0, start + (index + 1) * 0.05 - time.monotonic()))
    print(f"lines=10000 raw_bytes={200 * len(batch)}")


if __name__ == "__main__":
    main()
