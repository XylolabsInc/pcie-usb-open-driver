# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""ctypes binding of libxbridge.  XBRIDGE_LIBRARY names the library if it is not in driver/build."""
import ctypes as C
import errno
import os
from pathlib import Path

U8, U16, U32, U64, SZ, PTR = C.c_uint8, C.c_uint16, C.c_uint32, C.c_uint64, C.c_size_t, C.c_void_p
CONTROL = C.CFUNCTYPE(C.c_int, PTR, U8, U8, U16, U16, PTR, U16, C.c_uint)
BULK = C.CFUNCTYPE(C.c_int, PTR, U8, PTR, SZ, C.POINTER(SZ), C.c_uint)
SUBMIT = C.CFUNCTYPE(C.c_int, PTR, U8, PTR, SZ, C.POINTER(PTR), C.c_uint)
FINISH = C.CFUNCTYPE(C.c_int, PTR, PTR, C.POINTER(SZ), C.c_uint)
CANCEL = C.CFUNCTYPE(None, PTR, PTR)
CLOSE = C.CFUNCTYPE(None, PTR)
MMIO, PREFETCH = 0x10000000, 0x800000000  # where BARs go
SRAM, SYS = 0x200000, 0x820000             # the dock's memory as the device sees it


class Transport(C.Structure):
    _fields_ = [("control", CONTROL), ("bulk", BULK), ("submit", SUBMIT),
                ("finish", FINISH), ("cancel", CANCEL), ("close", CLOSE)]


class Bar(C.Structure):
    _fields_ = [("address", U64), ("size", U64), ("flags", U32), ("index", C.c_uint)]


class DmaConfig(C.Structure):
    _fields_ = [("registers", U64), ("register_bytes", U64), ("lists_bar", U64), ("lists_device", U64),
                ("lists_bytes", U64), ("scratch_device", U64), ("trigger", C.c_int), ("channel", C.c_uint)]


def library(path=None):
    default = Path(__file__).resolve().parents[1]/"build"/("libxbridge."+("dylib" if os.uname().sysname == "Darwin" else "so"))
    lib = C.CDLL(str(Path(path or os.environ.get("XBRIDGE_LIBRARY", default)).resolve()))
    specs = {
        "open_transport": ([C.POINTER(Transport), PTR, C.c_int, C.POINTER(PTR)], C.c_int),
        "usb_find": ([C.c_uint, C.POINTER(C.c_uint), C.POINTER(C.c_uint)], C.c_int),
        "usb_open": ([C.c_uint, C.c_uint, C.POINTER(PTR)], C.c_int),
        "close": ([PTR], None), "product": ([PTR], C.c_char_p), "speed": ([PTR], C.c_int),
        "set_timeout": ([PTR, C.c_uint], C.c_int),
        "xdata_read": ([PTR, U8, U16, PTR, SZ], C.c_int),
        "xdata_write": ([PTR, U8, U16, PTR, SZ], C.c_int),
        "pcie_power": ([PTR, C.c_int, C.c_int], C.c_int),
        "tlp": ([PTR, U8, U64, C.POINTER(U32), C.c_uint], C.c_int),
        "mem_read": ([PTR, U64, PTR, SZ], C.c_int), "mem_write": ([PTR, U64, PTR, SZ], C.c_int),
        "cfg_read": ([PTR]+[C.c_uint]*5+[C.POINTER(U32)], C.c_int),
        "cfg_write": ([PTR]+[C.c_uint]*5+[U32], C.c_int),
        "pcie_route": ([PTR, C.c_uint], C.c_int),
        "pcie_find": ([PTR, C.POINTER(C.c_uint)], C.c_int),
        "pcie_bars": ([PTR, C.c_uint, C.POINTER(Bar)], C.c_int),
        "pcie_assign": ([PTR, C.c_uint, C.POINTER(Bar), U64, U64], C.c_int),
        "pcie_master": ([PTR, C.c_uint, C.c_int], C.c_int),
        "pcie_capability": ([PTR, C.c_uint, C.c_uint, C.c_int, C.POINTER(C.c_uint)], C.c_int),
        "sram_write": ([PTR, C.c_uint, PTR, SZ], C.c_int),
        "sram_read_start": ([PTR, C.c_uint, PTR, SZ, C.POINTER(PTR)], C.c_int),
        "sram_read_finish": ([PTR, PTR, SZ], C.c_int),
        "fence_wait": ([PTR, U32, C.c_uint], C.c_int),
        "dma_configure": ([PTR, C.POINTER(DmaConfig)], C.c_int),
        "dma_copy": ([PTR, C.c_int, U64, PTR, SZ], C.c_int),
    }
    return declare(lib, specs)


def declare(lib, specs):
    """Set the types of xb_NAME for each {NAME: (arguments, result)} the build has."""
    for name, (args, result) in specs.items():
        fn = getattr(lib, "xb_"+name, None)
        if fn is not None:
            fn.argtypes, fn.restype = args, result
    return lib


def check(rc):
    if rc < 0:
        raise OSError(-rc, os.strerror(-rc))
    return rc


def _uint(value, bits):
    if not isinstance(value, int) or isinstance(value, bool) or not (0 <= value < (1 << bits)):
        raise ValueError(f"expected integer in 0..{1 << bits}")
    return value


def docks(lib=None):
    """BUS:ADDRESS of every dock with the open firmware."""
    lib, found = lib or library(), []
    bus, address = C.c_uint(), C.c_uint()
    while (rc := lib.xb_usb_find(len(found), C.byref(bus), C.byref(address))) != -errno.ENODEV:
        check(rc)
        found.append(f"{bus.value}:{address.value}")
    return found


class Bridge:
    def __init__(self, lib=None, *, emulator=None, device=None):
        self.lib, self.handle, self.emulator = lib or library(), PTR(), emulator
        self.bus = None
        if (emulator is None) == (device is None):
            raise ValueError("select exactly one emulator or explicit device")
        if emulator is not None:
            check(self.lib.xb_open_transport(C.byref(emulator.transport), None, emulator.usb2, C.byref(self.handle)))
        else:
            bus, addr = (_uint(int(part), 32) for part in device.split(":"))
            check(self.lib.xb_usb_open(bus, addr, C.byref(self.handle)))

    def close(self):
        if self.handle:
            self.lib.xb_close(self.handle)
            self.handle = PTR()

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

    def find(self):
        """Find the device, open the bridge windows to it and return its PCIe bus."""
        bus = C.c_uint()
        check(self.lib.xb_pcie_find(self.handle, C.byref(bus)))
        self.bus = bus.value
        return self.bus

    def cfg_read(self, reg, size=4, bus=None):
        value = U32()
        bus = self.where() if bus is None else _uint(bus, 32)
        check(self.lib.xb_cfg_read(self.handle, bus, 0, 0, _uint(reg, 32), _uint(size, 32), C.byref(value)))
        return value.value

    def where(self):
        return self.find() if self.bus is None else self.bus

    def cfg_write(self, reg, value, size=4, bus=None):
        bus = self.where() if bus is None else _uint(bus, 32)
        check(self.lib.xb_cfg_write(self.handle, bus, 0, 0, _uint(reg, 32), _uint(size, 32), _uint(value, 32)))

    def bars(self):
        """Sizes, flags and current addresses of the six BARs."""
        bars = (Bar*6)()
        check(self.lib.xb_pcie_bars(self.handle, self.where(), bars))
        return bars

    def setup(self):
        """Find the device and give its BARs addresses.  Bus mastering is off afterwards."""
        self.find()
        bars = self.bars()
        check(self.lib.xb_pcie_assign(self.handle, self.bus, bars, MMIO, PREFETCH))
        return bars

    def map(self):
        """Like setup, but leaves the addresses alone if the device decodes memory already."""
        return self.bars() if self.cfg_read(4, 2) & 2 else self.setup()

    def master(self, on):
        """Let the device send its own reads and writes, or stop it."""
        check(self.lib.xb_pcie_master(self.handle, self.where(), on))

    def read32(self, address):
        """One 4-byte read.  An address that does not answer ends in an error."""
        value = U32()
        check(self.lib.xb_tlp(self.handle, 0x20, _uint(address, 64), C.byref(value), 4))
        return value.value

    def write32(self, address, value):
        check(self.lib.xb_tlp(self.handle, 0x60, _uint(address, 64), C.byref(U32(_uint(value, 32))), 4))

    def sram_write(self, offset, data):
        """Fill the dock's buffer, which the device sees at SRAM; the size is a multiple of 512."""
        check(self.lib.xb_sram_write(self.handle, _uint(offset, 32), bytes(data), len(data)))

    def xdata_read(self, address, size):
        """Read the memory of the dock's processor; 0xF000 shows the first 4 KiB of the buffer, 0xA000 the page at SYS."""
        address = _uint(address, 16)
        size = _uint(size, C.sizeof(SZ) * 8)
        if size > 0x10000 - address:
            raise OSError(errno.EINVAL, os.strerror(errno.EINVAL))
        data = C.create_string_buffer(size)
        check(self.lib.xb_xdata_read(self.handle, 0, address, data, size))
        return data.raw

    def xdata_write(self, address, data):
        check(self.lib.xb_xdata_write(self.handle, 0, _uint(address, 16), bytes(data), len(data)))

    def read(self, address, size):
        address = _uint(address, 64)
        size = _uint(size, C.sizeof(SZ) * 8)
        if address % 4 or size % 4 or address + size >= (1 << 64) or size >= (1 << (C.sizeof(SZ) * 8 - 1)):
            raise OSError(errno.EINVAL, os.strerror(errno.EINVAL))
        data = C.create_string_buffer(size)
        check(self.lib.xb_mem_read(self.handle, address, data, size))
        return data.raw

    def write(self, address, data):
        check(self.lib.xb_mem_write(self.handle, _uint(address, 64), bytes(data), len(data)))
