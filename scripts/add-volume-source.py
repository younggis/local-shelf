"""Add a whole-volume source straight into the index database.

The desktop UI has the same action ("来源 → 添加整盘"), but automation needs a
non-interactive path. This helper writes the same row the command writes.

Usage:
    python scripts/add-volume-source.py --path D:\\ [--ocr]
    python scripts/add-volume-source.py --list
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import sys


def default_db() -> str:
    return os.path.join(
        os.environ.get("LOCALAPPDATA", ""),
        "com.knowledgebase.localsearch",
        "index.db",
    )


def root_key(path: str) -> str:
    cleaned = path.replace("/", "\\")
    if len(cleaned) > 3:
        cleaned = cleaned.rstrip("\\")
    if len(cleaned) == 2 and cleaned[1] == ":":
        cleaned += "\\"
    return cleaned.lower()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default=default_db())
    parser.add_argument("--path", default="")
    parser.add_argument("--label", default="")
    parser.add_argument("--ocr", action="store_true", help="OCR images under this root")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1

    connection = sqlite3.connect(args.db)
    if args.list:
        for row in connection.execute(
            "SELECT id, label, kind, display_path, whole_drive, ocr_images, enabled"
            " FROM sources ORDER BY id"
        ):
            print(row)
        connection.close()
        return 0

    if not args.path:
        print("--path is required")
        return 1
    key = root_key(args.path)
    label = args.label or f"整盘 {args.path}"
    existing = connection.execute(
        "SELECT id FROM sources WHERE root_key = ?", (key,)
    ).fetchone()
    if existing:
        connection.execute(
            "UPDATE sources SET whole_drive = 1, ocr_images = ?, enabled = 1,"
            " state = 'pending', label = ? WHERE id = ?",
            (1 if args.ocr else 0, label, existing[0]),
        )
        print(f"updated source id={existing[0]} root_key={key}")
    else:
        connection.execute(
            "INSERT INTO sources(rule_id, rule_version, label, kind, app_ids, root_key,"
            " display_path, enabled, confidence, evidence, state, whole_drive, ocr_images,"
            " created_at, updated_at)"
            " VALUES('manual.volume', 1, ?, 'volume', '[]', ?, ?, 1, 'verified',"
            " ? , 'pending', 1, ?, datetime('now'), datetime('now'))",
            (
                label,
                key,
                args.path,
                json.dumps(["user_added_volume"]),
                1 if args.ocr else 0,
            ),
        )
        print(f"inserted source root_key={key} ocr={args.ocr}")
    connection.commit()
    connection.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
