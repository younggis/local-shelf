"""Diagnose extraction job state and throughput (read-only).

Usage: python scripts/inspect-jobs.py [--db path] [--limit 10]
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import sys
import time


def default_db() -> str:
    return os.path.join(
        os.environ.get("LOCALAPPDATA", ""),
        "com.knowledgebase.localsearch",
        "index.db",
    )


def sample(db: str) -> tuple[int, int]:
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=5)
    try:
        done = con.execute("select count(*) from jobs where state='done'").fetchone()[0]
        chunks = con.execute("select count(*) from chunks").fetchone()[0]
        return done, chunks
    finally:
        con.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default=default_db())
    parser.add_argument("--limit", type=int, default=10)
    parser.add_argument("--rate", type=int, default=0, help="sample extraction rate for N seconds")
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print("database not found:", args.db)
        return 1

    if args.rate:
        before_jobs, before_chunks = sample(args.db)
        print(f"sampling for {args.rate}s ...")
        time.sleep(args.rate)
        after_jobs, after_chunks = sample(args.db)
        print(
            f"jobs done: +{after_jobs - before_jobs} in {args.rate}s "
            f"({(after_jobs - before_jobs) / max(args.rate, 1):.2f}/s), "
            f"chunks: +{after_chunks - before_chunks}"
        )

    con = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True, timeout=5)
    cur = con.cursor()

    print("== jobs by state ==")
    for row in cur.execute("select state, count(*) from jobs group by state"):
        print(" ", row)

    print("\n== running / recent failures ==")
    for row in cur.execute(
        "select id, state, attempts, lease_until, last_error, substr(payload, 1, 160)"
        " from jobs where state in ('running','failed') order by id limit ?",
        (args.limit,),
    ):
        print(" ", row)

    print("\n== oldest queued ==")
    for row in cur.execute(
        "select id, priority, attempts, substr(payload, 1, 160) from jobs"
        " where state='queued' order by priority, id limit ?",
        (args.limit,),
    ):
        print(" ", row)

    print("\n== completed in the last hour ==")
    for row in cur.execute(
        "select count(*) from jobs where state='done' and updated_at > datetime('now','-1 hour')"
    ):
        print(" ", row)

    print("\n== recent completed payloads ==")
    for row in cur.execute(
        "select payload from jobs where state='done' order by id desc limit ?", (args.limit,)
    ):
        try:
            payload = json.loads(row[0])
            print(
                "  ",
                payload.get("ext"),
                payload.get("size"),
                str(payload.get("path"))[-70:],
            )
        except (TypeError, ValueError):
            print("  unparsable payload")

    con.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
