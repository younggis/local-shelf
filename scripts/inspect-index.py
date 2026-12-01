"""Inspect the installed application's index without modifying it.

Usage:
    python scripts/inspect-index.py
    python scripts/inspect-index.py --query 报价单
    python scripts/inspect-index.py --db <path>

Opens the database read-only, so it is safe while the app is running.
"""

from __future__ import annotations

import argparse
import os
import sqlite3
import sys


def default_db() -> str:
    local = os.environ.get("LOCALAPPDATA", "")
    return os.path.join(local, "com.knowledgebase.localsearch", "index.db")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default=default_db())
    parser.add_argument("--query", default="")
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1
    connection = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True, timeout=5)
    connection.row_factory = sqlite3.Row
    cur = connection.cursor()

    def table(title: str, sql: str, params: tuple = ()) -> None:
        print(f"\n== {title} ==")
        try:
            for row in cur.execute(sql, params):
                print("  " + " | ".join(str(value) for value in tuple(row)))
        except sqlite3.Error as error:
            print(f"  error: {error}")

    table("sources", "select id, label, enabled, confidence, state, display_path from sources order by id")
    table("scans", "select id, trigger, state, processed, discovered, error_count, started_at, finished_at from scans order by id desc limit 5")
    table("file states", "select state, count(*) from file_paths where deleted_at is null group by state")
    table("jobs", "select state, count(*) from jobs group by state")
    table("contents", "select extract_state, count(*) from contents group by extract_state")
    print("\n== totals ==")
    print("  files:", cur.execute("select count(*) from file_paths where deleted_at is null").fetchone()[0])
    print("  chunks:", cur.execute("select count(*) from chunks").fetchone()[0])

    if args.query:
        like = f"%{args.query}%"
        table(
            f"name matches for {args.query!r}",
            "select id, name, state, ext from file_paths where deleted_at is null and name like ? limit 10",
            (like,),
        )
        table(
            f"body matches for {args.query!r}",
            "select c.id, c.kind, substr(c.text, 1, 80) from chunks c where c.text like ? limit 10",
            (like,),
        )

    connection.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
