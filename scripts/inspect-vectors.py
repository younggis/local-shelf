"""Print stored embedding profiles, vector counts and coverage.

Usage:
    python scripts/inspect-vectors.py [--db PATH]
"""

from __future__ import annotations

import argparse
import os
import sqlite3
import sys


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--db",
        default=os.path.join(
            os.environ.get("LOCALAPPDATA", ""),
            "com.knowledgebase.localsearch",
            "index.db",
        ),
    )
    args = parser.parse_args()
    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1

    connection = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    profiles = connection.execute(
        "SELECT id, provider_kind, model_name, model_revision, dims FROM model_profiles"
    ).fetchall()
    print("profiles:")
    for row in profiles:
        print(f"  id={row[0]} {row[1]}/{row[2]} rev={row[3]} dims={row[4]}")
    total = connection.execute("SELECT count(*) FROM chunks").fetchone()[0]
    print(f"chunks: {total}")
    for row in profiles:
        count = connection.execute(
            "SELECT count(*) FROM embeddings WHERE profile_id = ?", (row[0],)
        ).fetchone()[0]
        print(f"  profile {row[0]}: {count} vectors ({count * 100.0 / max(total, 1):.2f}%)")
    connection.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
