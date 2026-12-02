"""Resolve a string's VA in Weixin.dll."""

from __future__ import annotations

import sys

import pefile

PATH = r"C:\Program Files\Tencent\Weixin\4.2.0.53\Weixin.dll"
needle = sys.argv[1].encode()
pe = pefile.PE(PATH, fast_load=True)
base = pe.OPTIONAL_HEADER.ImageBase
sections = [
    (base + s.VirtualAddress, s.PointerToRawData, s.SizeOfRawData)
    for s in pe.sections
]
with open(PATH, "rb") as handle:
    data = handle.read()
start = 0
while True:
    offset = data.find(needle, start)
    if offset < 0:
        break
    start = offset + 1
    for va, raw, size in sections:
        if raw <= offset < raw + size:
            print(f"0x{va + (offset - raw):X}  {needle.decode(errors='replace')}")
            break
