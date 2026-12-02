"""List crypto-related imports (bcrypt, crypt32, ncrypt) of Weixin binaries."""

from __future__ import annotations

import os

import pefile

root = r"C:\Program Files\Tencent\Weixin\4.2.0.53"
for name in sorted(os.listdir(root)):
    if not name.lower().endswith((".exe", ".dll")):
        continue
    path = os.path.join(root, name)
    try:
        pe = pefile.PE(path, fast_load=True)
        pe.parse_data_directories(
            directories=[pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_IMPORT"]]
        )
    except Exception:
        continue
    for entry in getattr(pe, "DIRECTORY_ENTRY_IMPORT", []):
        dll = entry.dll.decode(errors="replace").lower()
        if dll in {"bcrypt.dll", "ncrypt.dll", "crypt32.dll", "bcryptprimitives.dll"}:
            names = [imp.name.decode(errors="replace") for imp in entry.imports if imp.name]
            print(f"{name} -> {dll}: {names}")
    pe.close()
