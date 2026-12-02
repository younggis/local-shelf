"""Enable the deterministic model providers for UI verification.

This is a verification harness helper, not part of the shipped application:

* it edits only the local settings row (`app.settings`);
* it enables embedding + chat and pins the embedding dimension to 16 so the
  mock hash embedder matches;
* the application must be launched with ``LOCAL_SEARCH_MODEL_MOCK=1`` so the
  deterministic providers are selected instead of Ollama.

Usage:
    python scripts/seed-mock-settings.py          # enable mock model path
    python scripts/seed-mock-settings.py --reset  # disable it again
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


def default_settings() -> dict:
    """Mirror of `Settings::default()` in crates/search-core/src/model.rs.

    Used only when the application has never saved settings; keep in sync if the
    defaults change.
    """
    return {
        "scheduleMode": "daily",
        "dailyTime": "23:00",
        "idleSeconds": 600,
        "runOnStartup": True,
        "keepInTray": True,
        "extractConcurrency": 2,
        "ocrEnabled": True,
        "embeddingEnabled": False,
        "chatEnabled": False,
        "ollamaBaseUrl": "http://127.0.0.1:11434",
        "modelProvider": "ollama",
        "openaiBaseUrl": "https://api.openai.com/v1",
        "openaiApiKey": "",
        "embeddingModel": "bge-m3",
        "chatModel": "qwen2.5:7b",
        "embeddingDims": 1024,
        "autoScanDrives": True,
        "maxFileBytes": 256 * 1024 * 1024,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default=default_db())
    parser.add_argument("--dims", type=int, default=16)
    parser.add_argument("--reset", action="store_true")
    parser.add_argument(
        "--clear-vectors",
        action="store_true",
        help="delete stored vectors (and mock profiles) after updating settings",
    )
    args = parser.parse_args()

    if not os.path.exists(args.db):
        print(f"database not found: {args.db}")
        return 1

    connection = sqlite3.connect(args.db)
    row = connection.execute(
        "SELECT value FROM settings WHERE key = 'app.settings'"
    ).fetchone()

    settings = json.loads(row[0]) if row else default_settings()
    settings["embeddingEnabled"] = not args.reset
    settings["chatEnabled"] = not args.reset
    settings["embeddingDims"] = args.dims
    connection.execute(
        "INSERT INTO settings(key, value, updated_at) VALUES ('app.settings', ?, datetime('now')) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        (json.dumps(settings, ensure_ascii=False),),
    )
    if args.clear_vectors:
        connection.execute("DELETE FROM embeddings")
        connection.execute("DELETE FROM model_profiles")
        print("vectors and profiles cleared")
    connection.commit()
    connection.close()
    print(
        "mock model settings:",
        "enabled" if not args.reset else "disabled",
        f"dims={args.dims}",
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
