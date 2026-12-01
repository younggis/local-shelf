"""Profile the individual SQL stages used by search-core.

Usage:
    python scripts/profile-search.py --db <index.db> --query 5G
    python scripts/profile-search.py --db <index.db> --query 合同 --query 报价单

Read-only; reports per-stage milliseconds so a slow stage can be identified
without instrumenting the Rust code.
"""

from __future__ import annotations

import argparse
import os
import sqlite3
import sys
import time


def time_query(connection: sqlite3.Connection, label: str, sql: str, params: tuple) -> list:
    started = time.perf_counter()
    rows = connection.execute(sql, params).fetchall()
    elapsed = (time.perf_counter() - started) * 1000
    print(f"  {label:<38} {elapsed:8.2f} ms  rows={len(rows)}")
    return rows


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", required=True)
    parser.add_argument("--query", action="append", default=[])
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1
    connection = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    queries = args.query or ["报价单", "合同", "5G", "项目"]

    for query in queries:
        print(f"query {query!r}")
        bigram = f'"{query}"'
        time_query(
            connection,
            "name fts (bigram, bm25, 300)",
            "SELECT rowid, bm25(file_names_fts, 6.0, 0.5) FROM file_names_fts"
            " WHERE file_names_fts MATCH ? ORDER BY 2 LIMIT 300",
            (bigram,),
        )
        body = time_query(
            connection,
            "body fts (bigram, bm25, 300)",
            "SELECT c.id, c.content_id, bm25(chunk_fts) FROM chunk_fts"
            " JOIN chunks c ON c.id = chunk_fts.rowid"
            " WHERE chunk_fts MATCH ? ORDER BY 3 LIMIT 300",
            (bigram,),
        )
        content_ids = sorted({row[1] for row in body})[:300]
        if content_ids:
            placeholders = ",".join("?" * len(content_ids))
            time_query(
                connection,
                f"content_paths ({len(content_ids)} ids)",
                f"SELECT id, content_id FROM file_paths WHERE deleted_at IS NULL"
                f" AND content_id IN ({placeholders})",
                tuple(content_ids),
            )
        time_query(
            connection,
            "match count",
            "SELECT count(*) FROM chunk_fts WHERE chunk_fts MATCH ?",
            (bigram,),
        )
        print()

    connection.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
