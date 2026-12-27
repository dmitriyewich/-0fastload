#!/usr/bin/env python3
"""Read-only validation of fastload's GTA SA 1.0 US patch contracts.

Usage: python tools/check_gta.py path/to/gta_sa.exe
Requires only Python 3. No game files are modified or uploaded.
"""
import argparse
import hashlib
import struct
from pathlib import Path


CALLS = {
    0x748995: 0x538860,  # SetDirMyDocuments
    0x748C23: 0x5902B0,  # Init loading screen
    0x748C2B: 0x590860,  # Fade in
    0x748CF6: 0x507410,  # Startup tune
    0x748D15: 0x5078F0,  # Post loading
    0x748C9A: 0x590990,  # Fade out
    0x53ECCB: 0x53E770,  # Frontend idle
    0x53E80E: 0x619450,  # Camera begin
    0x578EF2: 0x5D1380,  # Check save slot
    0x578F37: 0x576AE0,  # Load error
    0x47C7EB: 0x50AC20,  # Script fade
    0x748E09: 0x53C680,  # Restart
    0x53E664: 0x50AC20,
    0x53E66E: 0x50B5D0,
    0x53E678: 0x50B6D0,
    0x538860: 0x744FB0,  # Native userfiles getter
}

SIGNATURES = {
    0x748A93: "a1 c0 d4 c8 00 83 f8 09 0f 87 02 03 00 00 ff 24 85 f8 8e 74 00",
    0x58FFCB: "a0 1c b3 ba 00 83 c4 08 84 c0",
    0x47C7E3: "b9 28 f0 b6 00 d9 1c 24",
    0x561B00: "c6 05 49 cb b7 00 00 c3",
    0x538865: "ba 60 1a b7 00",
    0x538870: "8a 08 40 88 0a 42 84 c9 75 f6",
    0x744FB0: "83 ec 0c 8d 44 24 00 50",
    0x74515C: "b8 68 23 c9 00 83 c4 0c c3",
    0x74516C: "b8 68 23 c9 00 83 c4 0c c3",
    0x745198: "b8 68 23 c9 00 83 c4 0c c3",
    0x578ED6: "a0 84 82 ba 00 84 c0 75 0b",
    0x578F29: "68 00 54 86 00 68 f8 53 86 00 6a 14 8b ce",
}

# Virtual data may be in BSS and must not be interpreted as on-disk bytes.
DATA_RANGES = {
    0xC8D4C0: 4,  # game state
    0xC8CF88: 4,  # window
    0xBAB318: 1,  # screen active
    0xBAB31C: 1,
    0xBA677A: 0x12E,  # menu flags through save slot
    0xBA8284: 1,  # request
    0xB72910: 1,  # mission pack
    0xB7CB49: 1,  # user pause
    0xC17034: 4,  # save status
    0xC16EDC: 2,  # clock and fade flags
    0xB6FC2C: 4,  # fade duration
    0xB6FC58: 2,  # fade direction
    0xA55FE2: 19,  # dynamically populated main.scm
    0xC92368: 256,  # native userfiles buffer
    0xB71A60: 256,  # CFileMgr current directory
}


class PE:
    def __init__(self, data):
        self.data = data
        if data[:2] != b"MZ":
            raise ValueError("not a DOS/PE image")
        pe = self.u32(0x3C)
        if data[pe:pe + 4] != b"PE\0\0" or self.u16(pe + 4) != 0x14C:
            raise ValueError("not an x86 PE image")
        optional = pe + 24
        if self.u16(optional) != 0x10B or self.u32(optional + 28) != 0x400000:
            raise ValueError("not PE32 at the expected GTA image base")
        self.base = self.u32(optional + 28)
        self.image_size = self.u32(optional + 56)
        self.sections = []
        offset = optional + self.u16(pe + 20)
        for i in range(self.u16(pe + 6)):
            header = offset + 40 * i
            virtual_size, rva, raw_size, raw = struct.unpack_from("<IIII", data, header + 8)
            flags = self.u32(header + 36)
            self.sections.append((rva, max(virtual_size, raw_size), raw, raw_size, flags))

    def u16(self, offset):
        return struct.unpack_from("<H", self.data, offset)[0]

    def u32(self, offset):
        return struct.unpack_from("<I", self.data, offset)[0]

    def section(self, address, size):
        rva = address - self.base
        if rva < 0 or rva + size > self.image_size:
            raise ValueError(f"{address:#x}: outside image")
        for start, span, raw, raw_size, flags in self.sections:
            if start <= rva and rva + size <= start + span:
                return rva - start, raw, raw_size, flags
        raise ValueError(f"{address:#x}: no matching section")

    def code(self, address, size):
        offset, raw, raw_size, flags = self.section(address, size)
        if not flags & 0x20000000 or offset + size > raw_size:
            raise ValueError(f"{address:#x}: not file-backed executable code")
        return self.data[raw + offset:raw + offset + size]


def audit(exe):
    data = exe.read_bytes()
    pe = PE(data)
    failures = []
    for site, dest in CALLS.items():
        expected = b"\xe8" + struct.pack("<i", dest - site - 5)
        if pe.code(site, 5) != expected:
            failures.append(f"CALL {site:#x} -> {dest:#x}")
        pe.code(dest, 1)
    for site, signature in SIGNATURES.items():
        expected = bytes.fromhex(signature)
        if pe.code(site, len(expected)) != expected:
            failures.append(f"signature {site:#x}")
    for address, size in DATA_RANGES.items():
        _, _, _, flags = pe.section(address, size)
        if not flags & 0x80000000:
            failures.append(f"data not writable {address:#x}")
    print(f"SHA256: {hashlib.sha256(data).hexdigest()}")
    print(f"{len(CALLS)} CALLs, {len(SIGNATURES)} signatures, {len(DATA_RANGES)} data ranges")
    if failures:
        for failure in failures:
            print(f"Mismatch: {failure}")
        return 1
    print("All static contracts matched. Runtime mod hooks and main.scm are checked in-game.")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    try:
        raise SystemExit(audit(parser.parse_args().exe))
    except (OSError, ValueError, struct.error) as error:
        parser.exit(1, f"{error}\n")
