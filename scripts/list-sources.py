"""List indexed sources with their roots and file counts.

Read-only. Usage:
    python scripts/list-sources.py [--db PATH] [--samples N] [--out FILE]

`--out` writes UTF-8 to a file, which avoids console code-page mangling of
Chinese source labels on Windows terminals.
"""

from __future__ import annotations

import argparse
import io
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
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--out", default="")
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1

    stream = io.StringIO()

    def emit(*values: object) -> None:
        print(*values, file=stream)

    connection = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    rows = connection.execute(
        """
        SELECT s.id, s.rule_id, s.label, s.display_path, s.confidence, s.state,
               s.enabled, s.app_ids
          FROM sources s
         ORDER BY s.enabled DESC, s.id
        """
    ).fetchall()

    total_files = connection.execute(
        "SELECT count(*) FROM file_paths WHERE deleted_at IS NULL"
    ).fetchone()[0]
    emit(f"indexed files: {total_files}")
    emit(f"sources: {len(rows)}")
    emit("")

    for source in rows:
        source_id, rule_id, label, display, confidence, state, enabled, app_ids = source
        count = connection.execute(
            """
            SELECT count(*) FROM file_paths p
             WHERE p.deleted_at IS NULL
               AND EXISTS (SELECT 1 FROM file_source_links l
                            WHERE l.path_id = p.id AND l.source_id = ? AND l.active = 1)
            """,
            (source_id,),
        ).fetchone()[0]
        flag = "启用" if enabled else "停用"
        emit(f"[{flag}] {label}")
        emit(f"    rule={rule_id} confidence={confidence} state={state} app={app_ids}")
        emit(f"    path={display}")
        emit(f"    files={count}")
        if args.samples > 0 and count:
            samples = connection.execute(
                """
                SELECT p.name FROM file_paths p
                 WHERE p.deleted_at IS NULL
                   AND EXISTS (SELECT 1 FROM file_source_links l
                                WHERE l.path_id = p.id AND l.source_id = ? AND l.active = 1)
                 ORDER BY p.mtime_ns DESC LIMIT ?
                """,
                (source_id, args.samples),
            ).fetchall()
            emit("    latest=" + " | ".join(row[0] for row in samples))
        emit("")

    connection.close()
    text = stream.getvalue()
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
