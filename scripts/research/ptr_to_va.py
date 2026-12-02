"""Find pointer-table entries referencing a string VA, then report their VAs."""

from __future__ import annotations

import struct
import sys

import pefile

PATH = r"C:\Program Files\Tencent\Weixin\4.2.0.53\Weixin.dll"
target = int(sys.argv[1], 16)
pe = pefile.PE(PATH, fast_load=True)
base = pe.OPTIONAL_HEADER.ImageBase
sections = [
    (s.Name.rstrip(b"\x00").decode(errors="replace"),
     base + s.VirtualAddress, s.PointerToRawData, s.SizeOfRawData)
    for s in pe.sections
]
with open(PATH, "rb") as handle:
    data = handle.read()
needle = struct.pack("<Q", target)
start = 0
hits = []
while True:
    offset = data.find(needle, start)
    if offset < 0:
        break
    start = offset + 1
    for name, va, raw, size in sections:
        if raw <= offset < raw + size:
            hits.append((name, va + (offset - raw)))
            break
for name, va in hits[:20]:
    print(f"pointer in {name} at va=0x{va:X}")
print(f"total {len(hits)}")
