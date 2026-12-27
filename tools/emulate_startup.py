#!/usr/bin/env python3
"""Exercise the compiled Win32 ASI against a local GTA PE in Unicorn.

This is a CPU-level smoke test, not a game launch. WinAPI, the frontend's
menu interaction and camera callbacks are explicitly emulated. No files are
written by the guest and no network or other process is accessed.
Install the optional test dependency: python -m pip install unicorn==2.1.4
Usage: python tools/emulate_startup.py gta_sa.exe !0fastload.asi
"""
import argparse
import collections
import struct
from pathlib import Path

from unicorn import Uc, UC_ARCH_X86, UC_MODE_32, UC_HOOK_CODE
from unicorn.x86_const import (
    UC_X86_REG_EAX, UC_X86_REG_ECX, UC_X86_REG_ESI,
    UC_X86_REG_ESP, UC_X86_REG_EFLAGS,
)

GAME = 0x400000
STUBS = 0x60000000
STOP = STUBS + 0xFF00
COMMAND_LINE = STUBS + 0xE000
SCRIPT_OBJECT = STUBS + 0xD000
STACK = 0x70000000
STACK_TOP = STACK + 0xF000
STATE = 0xC8D4C0
MENU = 0xBA6748
PAGE = MENU + 0x15D
SLOT = MENU + 0x15F
ACTIVE = MENU + 0x5C
ACTIVATE = MENU + 0x33
DEACTIVATE = MENU + 0x32
LOADING = MENU + 0x60
REQUEST = MENU + 0x1B3C
SAVE_STATUS = 0xC17034
CAMERA = 0xB6F028
DURATION = CAMERA + 0xC04
DIRECTION = CAMERA + 0xC30
WAIT = 0xA55FE2
SCRIPT = bytes.fromhex("01 00 05 f4 01 6a 01 05 e8 03 04 01 02 00 01 a2 c6 00 00")
COMMON = (0x748995, 0x748C23, 0x748C2B, 0x748CF6, 0x748D15, 0x748C9A)
SP = (0x53ECCB, 0x53E80E, 0x578EF2, 0x578F37, 0x748E09)


def u32(value):
    return struct.pack("<I", value & 0xFFFFFFFF)


def get32(data, offset=0):
    return struct.unpack_from("<I", data, offset)[0]


def round_page(size):
    return (size + 0xFFF) & ~0xFFF


def mov_byte(address, value):
    return b"\xc6\x05" + u32(address) + bytes([value])


def relcall(site, target):
    return b"\xe8" + u32(target - site - 5)


class Image:
    def __init__(self, path, cpu):
        data = path.read_bytes()
        pe = get32(data, 0x3C)
        assert data[:2] == b"MZ" and data[pe:pe + 4] == b"PE\0\0"
        assert struct.unpack_from("<H", data, pe + 4)[0] == 0x14C
        opt = pe + 24
        assert struct.unpack_from("<H", data, opt)[0] == 0x10B
        self.base = get32(data, opt + 28)
        self.size = round_page(get32(data, opt + 56))
        self.entry = self.base + get32(data, opt + 16)
        self.imports = self.base + get32(data, opt + 104)
        self.pages = {}
        cpu.mem_map(self.base, self.size)
        headers = get32(data, opt + 60)
        cpu.mem_write(self.base, data[:headers])
        for page in range(self.base, self.base + round_page(headers), 0x1000):
            self.pages[page] = 2
        section_table = opt + struct.unpack_from("<H", data, pe + 20)[0]
        for i in range(struct.unpack_from("<H", data, pe + 6)[0]):
            header = section_table + i * 40
            virtual_size, rva, raw_size, raw = struct.unpack_from("<IIII", data, header + 8)
            flags = get32(data, header + 36)
            if raw_size:
                cpu.mem_write(self.base + rva, data[raw:raw + raw_size])
            protection = (0x40 if flags & 0x80000000 else 0x20) if flags & 0x20000000 else (4 if flags & 0x80000000 else 2)
            for page in range(self.base + rva, self.base + rva + round_page(max(virtual_size, raw_size)), 0x1000):
                self.pages[page] = protection


class Machine:
    def __init__(self, exe, asi, samp=False, arizona=False, marker=None, accept=True, registry=True, missing_dirs=False):
        self.cpu = Uc(UC_ARCH_X86, UC_MODE_32)
        self.game = Image(exe, self.cpu)
        self.asi = Image(asi, self.cpu)
        assert self.game.base == GAME
        self.cpu.mem_map(STUBS, 0x10000)
        self.cpu.mem_map(STACK, 0x10000)
        self.cpu.mem_write(COMMAND_LINE, ("gta_sa.exe -c" if samp else "gta_sa.exe").encode("utf-16le") + b"\0\0")
        self.samp = samp
        self.arizona = arizona
        self.portable = False
        self.modloader = False
        self.marker = marker
        self.accept = accept
        self.registry = registry
        self.missing_dirs = missing_dirs
        self.calls = collections.Counter()
        self.api = {}
        self.paths = []
        self.extra_images = {}
        self.fail_flush = False
        self.fail_protect = False
        self.frontend = 0x53E770
        self.original = {site: bytes(self.cpu.mem_read(site, 5)) for site in COMMON + SP}
        self.cpu.hook_add(UC_HOOK_CODE, self.on_code)
        self.install_imports()
        self.install_getter_stubs()
        # The real game initializes these during startup; use zeroed cold state.
        self.put32(STATE, 0)
        self.put32(0xC8CF88, 0)
        self.put8(0xBAB318, 0)

    def put32(self, addr, value):
        self.cpu.mem_write(addr, u32(value))

    def put8(self, addr, value):
        self.cpu.mem_write(addr, bytes([value]))

    def read32(self, addr):
        return get32(self.cpu.mem_read(addr, 4))

    def read8(self, addr):
        return self.cpu.mem_read(addr, 1)[0]

    def cstring(self, addr, wide=False):
        result = bytearray()
        unit = 2 if wide else 1
        for offset in range(0, 2048, unit):
            value = bytes(self.cpu.mem_read(addr + offset, unit))
            if value == b"\0" * unit:
                return result.decode("utf-16le" if wide else "ascii")
            result.extend(value)
        raise AssertionError("unterminated test string")

    def stub(self, name, argc, callback, address=None, stdcall=True):
        addr = address if address is not None else STUBS + 0x100 + len(self.api) * 0x10
        self.api[addr] = (name, argc, callback)
        self.cpu.mem_write(addr, b"\xc2" + struct.pack("<H", argc * 4) if stdcall and argc else b"\xc3")
        return addr

    def on_code(self, cpu, address, _size, _):
        if address in self.api:
            name, argc, callback = self.api[address]
            sp = cpu.reg_read(UC_X86_REG_ESP)
            args = [self.read32(sp + 4 + 4 * i) for i in range(argc)]
            self.calls[name] += 1
            cpu.reg_write(UC_X86_REG_EAX, callback(*args) & 0xFFFFFFFF)

    def module(self, name):
        if name == 0:
            return GAME
        name = self.cstring(name, wide=True).lower()
        if name == "samp.dll" and self.samp:
            return 0x30000000
        if name == "arizona.asi" and self.arizona:
            return 0x31000000
        if name == "portablegta.asi" and self.portable:
            return 0x33000000
        if name == "modloader.asi" and self.modloader:
            return 0x34000000
        if name == "kernel32.dll":
            return 0x32000000
        return 0

    def memory_info(self, address, out, length):
        page = address & ~0xFFF
        for image in (self.game, self.asi):
            if image.base <= page < image.base + image.size:
                self.cpu.mem_write(out, struct.pack("<7I", page, image.base, 0x20, 0x1000, 0x1000, image.pages.get(page, 4), 0x1000000))
                return min(length, 28)
        for base in self.extra_images:
            if base <= page < base + 0x10000:
                self.cpu.mem_write(out, struct.pack("<7I", page, base, 0x20, 0x1000, 0x1000, 0x40, 0x1000000))
                return min(length, 28)
        for base in (STUBS, STACK):
            if base <= page < base + 0x10000:
                self.cpu.mem_write(out, struct.pack("<7I", page, base, 4, 0x1000, 0x1000, 4, 0x20000))
                return min(length, 28)
        return 0

    def protect(self, address, length, protection, old):
        if self.fail_protect:
            self.fail_protect = False
            return 0
        for image in (self.game, self.asi):
            if address in image.pages:
                self.put32(old, image.pages[address])
                for page in range(address, address + length, 0x1000):
                    image.pages[page] = protection
                return 1
        return 0

    def flush(self, *_):
        if self.fail_flush:
            self.fail_flush = False
            return 0
        return 1

    def pin(self, _flags, module, out):
        self.put32(out, module)
        return 1

    def open(self, path, *_):
        name = self.cstring(path)
        self.paths.append(name)
        if name.endswith("!0fastload_lastslot.bin"):
            return 0x66 if self.marker is not None else 0xFFFFFFFF
        return 0xFFFFFFFF if self.missing_dirs else 0x55

    def read(self, handle, buffer, _length, count, _overlapped):
        assert handle == 0x66 and self.marker is not None
        self.put8(buffer, self.marker)
        self.put32(count, 1)
        return 1

    def install_imports(self):
        def one(*_): return 1
        def get_proc(_module, name):
            if self.cstring(name) == "CreateFileA":
                return next(address for address, info in self.api.items() if info[0] == "CreateFileA")
            return 0

        specs = {
            "DisableThreadLibraryCalls": (1, one),
            "GetModuleHandleW": (1, self.module),
            "GetModuleHandleExW": (3, self.pin),
            "GetCommandLineW": (0, lambda: COMMAND_LINE),
            "GetProcAddress": (2, get_proc),
            "VirtualQuery": (3, self.memory_info),
            "VirtualProtect": (4, self.protect),
            "GetCurrentProcess": (0, lambda: 0xFFFFFFFF),
            "FlushInstructionCache": (3, self.flush),
            "CreateFileA": (7, self.open),
            "ReadFile": (5, self.read),
            "CloseHandle": (1, one),
            "GetCurrentProcessId": (0, lambda: 100),
            "GetLastError": (0, lambda: 2),
            "WriteFile": (5, lambda *_: 0),
            "MoveFileExA": (3, one),
            "DeleteFileA": (1, one),
            "Sleep": (1, lambda *_: 0),
        }
        descriptor = self.asi.imports
        while self.read32(descriptor):
            lookup = self.asi.base + self.read32(descriptor)
            name = self.cstring(self.asi.base + self.read32(descriptor + 12))
            assert name.lower() == "kernel32.dll", name
            iat = self.asi.base + self.read32(descriptor + 16)
            while self.read32(lookup):
                function = self.cstring(self.asi.base + self.read32(lookup) + 2)
                argc, callback = specs[function]
                self.put32(iat, self.stub(function, argc, callback))
                lookup += 4
                iat += 4
            descriptor += 20

    def install_getter_stubs(self):
        def reg_open(_key, _subkey, _reserved, _access, out):
            self.put32(out, 0x1234)
            return 0 if self.registry else 2

        def reg_query(_key, _name, _reserved, kind, data, size):
            path = b"C:\\Users\\Tester\\Documents\0"
            self.cpu.mem_write(data, path)
            self.put32(size, len(path))
            self.put32(kind, 1)
            return 0

        for address, name, argc, callback in (
            (0x858008, "RegOpenKeyExA", 5, reg_open),
            (0x85800C, "RegQueryValueExA", 6, reg_query),
            (0x858000, "RegCloseKey", 1, lambda *_: 0),
            (0x8580A0, "native_CreateFileA", 7, self.open),
            (0x858078, "native_CloseHandle", 1, lambda *_: 1),
            (0x858120, "native_CreateDirectoryA", 2, lambda *_: 1),
        ):
            self.put32(address, self.stub(name, argc, callback))
        self.stub("_chdir", 1, lambda *_: 0, 0x836F1E, stdcall=False)

    def enable_portable(self):
        base = 0x33000000
        self.cpu.mem_map(base, 0x10000)
        self.extra_images[base] = True
        self.portable = True
        self.cpu.mem_write(base + 0x2000, b"D:\\PortableGTA\\userfiles\0")
        self.stub("PortableGTA_getter", 0, lambda: base + 0x2000, base + 0x1000)
        self.cpu.mem_write(0x744FB0, b"\xe9" + u32(base + 0x1000 - 0x744FB0 - 5))

    def enable_modloader(self):
        base = 0x34000000
        self.cpu.mem_map(base, 0x10000)
        self.extra_images[base] = True
        self.modloader = True
        self.frontend = base + 0x1000
        self.cpu.mem_write(0x53ECCB, relcall(0x53ECCB, self.frontend))

    def call(self, address, args=(), ecx=0, esi=0, stdcall=False):
        sp = STACK_TOP - 4 * (len(args) + 1)
        self.cpu.mem_write(sp, u32(STOP) + b"".join(u32(x) for x in args))
        self.cpu.reg_write(UC_X86_REG_ESP, sp)
        self.cpu.reg_write(UC_X86_REG_ECX, ecx)
        self.cpu.reg_write(UC_X86_REG_ESI, esi)
        self.cpu.reg_write(UC_X86_REG_EFLAGS, 0x202)
        self.cpu.emu_start(address, STOP, count=200000)
        expected = STACK_TOP if stdcall else STACK_TOP - 4 * len(args)
        actual = self.cpu.reg_read(UC_X86_REG_ESP)
        assert actual == expected, f"stack mismatch at {address:#x}: {actual:#x} != {expected:#x}"
        return self.cpu.reg_read(UC_X86_REG_EAX)

    def hook(self, site):
        data = self.cpu.mem_read(site, 5)
        assert data[0] == 0xE8
        address = (site + 5 + get32(data, 1)) & 0xFFFFFFFF
        assert self.asi.base <= address < self.asi.base + self.asi.size, hex(address)
        return address

    def attach(self):
        assert self.call(self.asi.entry, (self.asi.base, 1, 0), stdcall=True) == 1
        for address in COMMON:
            self.hook(address)
        for address in SP:
            if self.samp:
                assert bytes(self.cpu.mem_read(address, 5)) == self.original[address]
            else:
                self.hook(address)

    def emulate_frontend(self):
        start = self.frontend
        camera_hook = self.hook(0x53E80E)
        slot_hook = self.hook(0x578EF2)
        error_hook = self.hook(0x578F37)
        # Native menu update is represented by initialization and its slot
        # validation branch. The plugin and all three hooks are actual ASI code.
        init = mov_byte(ACTIVE, 1) + mov_byte(ACTIVATE, 0) + mov_byte(PAGE, 42)
        code = b"\x80\x3d" + u32(PAGE) + b"\x0d\x74" + bytes([len(init)+2]) + init + b"\xeb"
        validate = b"\x0f\xb6\x05" + u32(SLOT) + b"\x50"
        validate += relcall(start + len(code) + 1 + len(validate), slot_hook)
        validate += b"\x83\xc4\x04\x84\xc0"
        accepted = mov_byte(DEACTIVATE, 1) + mov_byte(LOADING, 1) + mov_byte(REQUEST, 0)
        validate += b"\x74" + bytes([len(accepted)+2]) + accepted + b"\xeb"
        rejected = b"\x68" + u32(0x865400) + b"\x68" + u32(0x8653F8) + b"\x6a\x14\xb9" + u32(MENU)
        rejected += relcall(start + len(code) + 1 + len(validate) + 1 + len(rejected), error_hook)
        rejected += mov_byte(REQUEST, 0)
        validate += bytes([len(rejected)]) + rejected
        code += bytes([len(validate)]) + validate
        code += b"\x68" + u32(CAMERA)
        code += relcall(start + len(code), camera_hook) + b"\x83\xc4\x04\xc3"
        self.cpu.mem_write(start, code)

        def check(_slot):
            if not self.accept:
                self.put32(SAVE_STATUS, 7)
            return int(self.accept)

        self.stub("stock_CheckSlot", 1, check, 0x5D1380, stdcall=False)
        self.stub("stock_LoadError", 3, lambda *_: 0, 0x576AE0)
        self.stub("stock_CameraBegin", 1, lambda *_: 1, 0x619450, stdcall=False)

    def sp_test(self, legacy=False, foreign_menu=False):
        self.attach()
        self.call(self.hook(0x748995))
        assert self.read32(STATE) == 5
        initial_registry = self.calls["RegOpenKeyExA"]
        assert initial_registry == (0 if self.portable else 1)
        self.emulate_frontend()
        self.put32(STATE, 7)
        self.put8(ACTIVATE, 1)
        self.call(self.hook(0x53ECCB))
        assert self.calls["stock_CameraBegin"] == 0
        if foreign_menu:
            self.put8(PAGE, 33)
        self.call(self.hook(0x53ECCB))
        if foreign_menu:
            assert self.calls["stock_CheckSlot"] == 0
            assert self.calls["stock_CameraBegin"] == 1
            assert self.calls["RegOpenKeyExA"] == 1
            return dict(self.calls)
        if self.marker is None or self.marker >= 8:
            assert self.calls["stock_CheckSlot"] == 0
            assert self.calls["stock_CameraBegin"] == (0 if legacy else 1)
        elif self.accept:
            assert self.calls["stock_CheckSlot"] == 1
            assert self.read8(LOADING) == 1 and self.read8(SLOT) == self.marker
            assert self.calls["stock_CameraBegin"] == 0
        else:
            assert self.calls["stock_CheckSlot"] == 1
            assert self.calls["stock_LoadError"] == 0
            assert self.read8(PAGE) == 42 and self.read8(REQUEST) == 0
            assert self.read32(SAVE_STATUS) == 0
        if self.portable:
            assert self.calls["PortableGTA_getter"] == 2
            assert self.paths[-1] == "D:\\PortableGTA\\userfiles\\!0fastload_lastslot.bin"
        elif self.registry:
            # One real native getter invocation instead of the baseline two.
            assert self.calls["RegOpenKeyExA"] == (2 if legacy else 1)
            assert self.paths[-1] == self.cstring(0xC92368).rstrip("\\/") + "\\!0fastload_lastslot.bin"
        else:
            assert self.calls["RegOpenKeyExA"] == 2  # relative fallback uses native getter
        return dict(self.calls)

    def sp_splash_test(self):
        self.attach()
        self.call(self.hook(0x748995))
        for site, address, name, args, stdcall in (
            (0x748C23, 0x5902B0, "stock_InitScreen", (1, 0), False),
            (0x748C2B, 0x590860, "stock_FadeIn", (), False),
            (0x748C9A, 0x590990, "stock_FadeOut", (), False),
            (0x748CF6, 0x507410, "stock_StartTune", (), True),
        ):
            self.stub(name, len(args), lambda *_: 0, address, stdcall=stdcall)
            self.call(self.hook(site), args, ecx=0xB6BC90, stdcall=stdcall)
            assert self.calls[name] == 0
        # Cold flag is consumed by the first tune callback; later screens work.
        self.call(self.hook(0x748C23), (1, 0))
        assert self.calls["stock_InitScreen"] == 1

    def save_fade_test(self):
        self.attach()

        def restart():
            self.put8(0xC16EDC, 1)
            self.put8(0xC16EDD, 1)
            self.put32(DURATION, 0)
            self.cpu.mem_write(DIRECTION, b"\0\0")
            return 0

        self.stub("stock_Restart", 0, restart, 0x53C680)

        def fade(seconds, direction):
            self.put32(DURATION, seconds)
            self.cpu.mem_write(DIRECTION, struct.pack("<H", direction & 0xFFFF))
            return 0

        self.stub("stock_CameraFade", 2, fade, 0x50AC20)
        self.stub("stock_ProcessFade", 0, lambda: 0, 0x50B5D0)
        self.stub("stock_ProcessMusic", 0, lambda: 0, 0x50B6D0)
        self.call(self.hook(0x748E09))
        assert self.calls["stock_Restart"] == 1
        assert self.calls["stock_CameraFade"] == 1
        assert self.calls["stock_ProcessFade"] == 1
        assert self.calls["stock_ProcessMusic"] == 1
        assert self.read8(0xC16EDC) == self.read8(0xC16EDD) == 0
        assert self.read32(DURATION) == 0
        self.put8(0xC16EDC, 1)
        self.call(self.hook(0x748E09))
        assert self.calls["stock_Restart"] == 2 and self.calls["stock_CameraFade"] == 1

    def splash_guard_test(self):
        self.cpu.mem_write(0x748C9A, b"\x90" * 5)
        assert self.call(self.asi.entry, (self.asi.base, 1, 0), stdcall=True) == 1
        assert self.cpu.mem_read(0x748C9A, 5) == b"\x90" * 5
        self.call(self.hook(0x748995))
        self.stub("stock_InitScreen", 2, lambda *_: 0, 0x5902B0, stdcall=False)
        self.call(self.hook(0x748C23), (1, 0))
        assert self.calls["stock_InitScreen"] == 0
        site = 0x58FFCB
        code = self.cpu.mem_read(site, 5)
        assert code[0] == 0xE9
        guard = (site + 5 + get32(code, 1)) & 0xFFFFFFFF
        assert self.asi.base <= guard < self.asi.base + self.asi.size
        # The real RenderSplash frame has 0x18 locals and two pending arguments.
        sp = STACK_TOP - 0x24
        self.put32(sp + 0x20, STOP)
        self.cpu.reg_write(UC_X86_REG_ESP, sp)
        self.cpu.reg_write(UC_X86_REG_EFLAGS, 0x202)
        self.cpu.emu_start(guard, STOP, count=1000)
        assert self.cpu.reg_read(UC_X86_REG_ESP) == STACK_TOP

    def samp_test(self):
        self.attach()
        self.call(self.hook(0x748995))
        assert self.read32(STATE) == 0
        self.cpu.mem_write(WAIT, SCRIPT)
        self.put32(STATE, 9)
        self.put8(PAGE, 42)
        self.put8(ACTIVE, 0)
        self.put8(0xB7CB49, 1)
        self.stub("stock_PostLoading", 0, lambda: 0, 0x5078F0)
        self.call(self.hook(0x748D15), ecx=0xB6BC90, stdcall=True)
        assert self.read8(0xB7CB49) == 0
        assert self.cpu.mem_read(WAIT + 3, 2) == (b"\xf4\x01" if self.arizona else b"\0\0")

        def camera_fade(seconds, direction):
            self.put32(DURATION, seconds)
            self.cpu.mem_write(DIRECTION, struct.pack("<H", direction & 0xFFFF))
            return 0

        self.stub("stock_CameraFade", 2, camera_fade, 0x50AC20)
        self.put32(SCRIPT_OBJECT + 0x14, WAIT + 12)
        self.call(self.hook(0x47C7EB), (0x3F800000, 1), ecx=CAMERA, esi=SCRIPT_OBJECT, stdcall=True)
        assert self.read32(DURATION) == 0
        assert self.cpu.mem_read(WAIT, len(SCRIPT)) == SCRIPT
        self.call(self.hook(0x47C7EB), (0x3F800000, 1), ecx=CAMERA, esi=SCRIPT_OBJECT, stdcall=True)
        assert self.read32(DURATION) == 0x3F800000


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("asi", type=Path)
    parser.add_argument("--baseline", type=Path, help="optional previous compiled ASI")
    args = parser.parse_args()
    for name, options in [
        ("SP no marker", {}),
        ("SP valid marker", {"marker": 3}),
        ("SP invalid marker", {"marker": 8}),
        ("SP rejected save", {"marker": 2, "accept": False}),
        ("SP native path fallback", {"registry": False}),
        ("SP directories missing", {"marker": 5, "missing_dirs": True}),
    ]:
        machine = Machine(args.exe, args.asi, **options)
        calls = machine.sp_test()
        print(f"PASS {name}: native getter={calls['RegOpenKeyExA']}, camera={calls.get('stock_CameraBegin', 0)}")
    portable = Machine(args.exe, args.asi, marker=4)
    portable.enable_portable()
    portable.sp_test()
    print("PASS PortableGTA: redirected marker path")
    modloader = Machine(args.exe, args.asi, marker=7)
    modloader.enable_modloader()
    modloader.sp_test()
    print("PASS Mod Loader: external frontend and direct CreateFileA")
    Machine(args.exe, args.asi, marker=3).sp_test(foreign_menu=True)
    print("PASS non-startup menu: no autoload")
    unsupported = Machine(args.exe, args.asi)
    unsupported.put8(0x748A93, 0x90)
    assert unsupported.call(unsupported.asi.entry, (unsupported.asi.base, 1, 0), stdcall=True) == 1
    assert all(bytes(unsupported.cpu.mem_read(site, 5)) == original for site, original in unsupported.original.items())
    print("PASS unsupported host: no patches")
    conflict = Machine(args.exe, args.asi)
    conflict.put8(COMMON[1], 0x90)
    assert conflict.call(conflict.asi.entry, (conflict.asi.base, 1, 0), stdcall=True) == 1
    assert all(bytes(conflict.cpu.mem_read(site, 5)) == conflict.original[site] for site in COMMON if site != COMMON[1])
    assert conflict.read8(COMMON[1]) == 0x90
    print("PASS incompatible startup hook: common patch group untouched")
    for fault in ("fail_protect", "fail_flush"):
        machine = Machine(args.exe, args.asi)
        setattr(machine, fault, True)
        assert machine.call(machine.asi.entry, (machine.asi.base, 1, 0), stdcall=True) == 1
        assert all(bytes(machine.cpu.mem_read(site, 5)) == machine.original[site] for site in COMMON)
        print(f"PASS {fault}: common patch group rolled back")
    Machine(args.exe, args.asi).sp_splash_test()
    print("PASS SP initial screens and tune: suppressed only during cold startup")
    Machine(args.exe, args.asi).save_fade_test()
    print("PASS SP save fade: native restart, music and foreign pending state preserved")
    Machine(args.exe, args.asi, samp=True, arizona=True).splash_guard_test()
    print("PASS Arizona splash guard: native stack balanced")
    late = Machine(args.exe, args.asi)
    late.attach()
    late.samp = True
    late.call(late.hook(0x748995))
    assert late.read32(STATE) == 0
    print("PASS late SA:MP module: native state transition preserved")
    mismatch = Machine(args.exe, args.asi, samp=True)
    mismatch.attach()
    mismatch.cpu.mem_write(WAIT, SCRIPT)
    mismatch.put8(WAIT + 5, 0x90)
    mismatch.stub("stock_PostLoading", 0, lambda: 0, 0x5078F0)
    original_fade = bytes(mismatch.cpu.mem_read(0x47C7EB, 5))
    mismatch.call(mismatch.hook(0x748D15), ecx=0xB6BC90, stdcall=True)
    assert bytes(mismatch.cpu.mem_read(0x47C7EB, 5)) == original_fade
    assert mismatch.cpu.mem_read(WAIT + 3, 2) == b"\xf4\x01"
    print("PASS modified SA:MP script: no fade patch")
    for arizona in (False, True):
        Machine(args.exe, args.asi, samp=True, arizona=arizona).samp_test()
        print(f"PASS {'Arizona' if arizona else 'SA:MP'}: one-shot camera fade, WAIT restored")
    print("20 CPU-emulated scenarios passed (not a full GTA launch).")
    if args.baseline:
        for marker in (None, 3):
            old = Machine(args.exe, args.baseline, marker=marker).sp_test(legacy=True)
            new = Machine(args.exe, args.asi, marker=marker).sp_test()
            keys = ("RegOpenKeyExA", "RegQueryValueExA", "RegCloseKey",
                    "native_CreateFileA", "native_CloseHandle", "native_CreateDirectoryA")
            old_count = sum(old.get(key, 0) for key in keys)
            new_count = sum(new.get(key, 0) for key in keys)
            assert (old_count, new_count) == (18, 9)
            print(f"BASELINE vs AUDIT (marker={marker}): native WinAPI calls {old_count} -> {new_count}, "
                  f"normal camera draws in first two ticks {old.get('stock_CameraBegin', 0)} -> {new.get('stock_CameraBegin', 0)}")


if __name__ == "__main__":
    main()
