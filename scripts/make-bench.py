"""Generate a synthetic metadata benchmark fixture.

Creates N small files spread over M folders so the scanner's metadata pass can be
measured without extraction influencing the numbers (use the smoke harness with
``--metadata-only``).

Usage:
    python scripts/make-bench.py --root target/bench-fixture --files 50000
    python scripts/make-bench.py --root target/bench-fixture --clean
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import time


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default="target/bench-fixture")
    parser.add_argument("--files", type=int, default=50_000)
    parser.add_argument("--per-folder", type=int, default=1_000)
    parser.add_argument("--clean", action="store_true")
    args = parser.parse_args()

    root = os.path.abspath(args.root)
    if args.clean:
        if os.path.isdir(root):
            shutil.rmtree(root)
            print(f"removed {root}")
        return 0

    if os.path.isdir(root):
        shutil.rmtree(root)
    started = time.time()
    folders = max(1, args.files // max(1, args.per_folder))
    written = 0
    for folder_index in range(folders):
        folder = os.path.join(root, f"batch{folder_index:03d}")
        os.makedirs(folder, exist_ok=True)
        for item in range(args.per_folder):
            number = folder_index * args.per_folder + item
            if number >= args.files:
                break
            path = os.path.join(folder, f"doc-{number:06d}.txt")
            with open(path, "w", encoding="utf-8") as handle:
                handle.write(f"metadata benchmark file {number}")
            written += 1
    print(f"created {written} files in {time.time() - started:.1f}s under {root}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
