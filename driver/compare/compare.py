#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Put the Rust version beside version 0.1.0, which is C and Python.

  libraries  the same calls to both libraries, each on the Python and on the Rust model: every USB request with its data,
             its time limit and its answer, every result, and the memory of the models afterwards
  models     the same USB requests to both models, also wrong ones: every answer and the memory afterwards
  programs   xbctl and the examples: output and exit status

compare.sh builds everything and starts this."""
import argparse
import ctypes as C
from pathlib import Path
import random
import struct
import subprocess
import sys

sys.dont_write_bytecode = True
p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("--old", type=Path, required=True, help="driver/ of version 0.1.0")
p.add_argument("--old-library", required=True)
p.add_argument("--new-library", required=True)
p.add_argument("--model-library", required=True)
p.add_argument("--bin", type=Path, required=True, help="directory with xbctl and examples/")
p.add_argument("--runs", type=int, default=300, help="random sequences of each kind")
p.add_argument("--steps", type=int, default=60, help="calls in one sequence")
p.add_argument("--seed", type=int, default=1)
args = p.parse_args()
sys.path[:0] = [str(args.old/"python"), str(args.old/"emulator")]
import xbridge as X
from handmade import Handmade, ProtocolError
from nvme import Nvme

PTR, SZ = C.c_void_p, C.c_size_t
libs = {"C": X.library(args.old_library), "Rust": X.library(args.new_library)}
rs = C.CDLL(str(Path(args.model_library).resolve()))
for name, types, result in (("new", [C.c_int, C.c_int, SZ, C.c_int, C.c_int], PTR), ("free", [PTR], None),
                            ("set", [PTR, C.c_char_p, C.c_int], None), ("device_write", [PTR, C.c_uint64, C.c_char_p, SZ], C.c_int),
                            ("memory", [PTR, C.c_int, C.c_int, C.POINTER(SZ)], PTR), ("text", [PTR, C.POINTER(SZ)], PTR)):
    f = getattr(rs, "model_"+name)
    f.argtypes, f.restype = types, result
IMPLEMENTATION = {n: t(("model_"+n, rs)) for n, t in
                  (("control", X.CONTROL), ("bulk", X.BULK), ("submit", X.SUBMIT), ("finish", X.FINISH), ("cancel", X.CANCEL))}
DRAM, LISTS = Handmade.DRAM, Handmade.LISTS
BARS = (0x800000000, 0, 0x10000000, 0x10008000)


class Python:
    def __init__(self, nvme, usb2, phase, bus):
        self.m = Nvme() if nvme else Handmade(usb2=usb2, trigger="phase" if phase else "dword", endpoint_bus=bus)
        self.functions = dict(zip(("control", "bulk", "submit", "finish", "cancel"), self.m.callbacks))
        self.user = None

    def set(self, name, value):
        setattr(self.m, name, value)

    def device_write(self, address, data):
        try:
            self.m.write_memory(address, data, device=True)
        except ProtocolError:
            return 1
        return 0

    def poke(self, part, number, at, data):
        self.parts()[part, number][at:at+len(data)] = data

    def parts(self):
        m = self.m
        return {(0, 0): m.sram, (1, 0): m.sys, (2, 0): m.cq, (3, 0): m.dram} | {(4, i): x for i, x in enumerate(m.xdata)} \
            | {(5, i): x for i, x in enumerate(m.config)} | {(6, i): x for i, x in enumerate(m.bar_data)}

    def state(self):
        return {k: bytes(v) for k, v in self.parts().items()}

    def text(self):
        m = self.m
        return "\n".join([*map(repr, m.log), *m.errors, f"{int(m.stream is not None)} {int(m.f2 is not None)} {len(m.pending)}"])

    def close(self):
        pass


class Rust:
    def __init__(self, nvme, usb2, phase, bus):
        self.user = rs.model_new(nvme, usb2, 8 << 20, phase, bus)
        self.functions = IMPLEMENTATION
        self.keys = [(i, 0) for i in range(4)]+[(4, 0), (4, 1)]+[(5, i) for i in range(bus+1)]+[(6, i) for i in range(6)]

    def set(self, name, value):
        rs.model_set(self.user, name.encode(), value)

    def device_write(self, address, data):
        return rs.model_device_write(self.user, address, data, len(data))

    def memory(self, part, number):
        size = SZ()
        return rs.model_memory(self.user, part, number, C.byref(size)), size.value

    def poke(self, part, number, at, data):
        C.memmove(self.memory(part, number)[0]+at, data, len(data))

    def state(self):
        return {k: C.string_at(*self.memory(*k)) for k in self.keys}

    def text(self):
        size = SZ()
        return C.string_at(rs.model_text(self.user, C.byref(size)), size.value).decode()

    def close(self):
        rs.model_free(self.user)


class Recorder:
    """Hands requests on to a model and writes them down with their data and answers."""
    def __init__(self, model):
        self.model, self.rows, self.waiting, self.reads = model, [], False, {}
        self.transport = X.Transport(X.CONTROL(self.control), X.BULK(self.bulk), X.SUBMIT(self.submit),
                                     X.FINISH(self.finish), X.CANCEL(self.cancel), X.CLOSE(lambda _: None))

    def row(self, *what, ms=None):
        # What is left of the time in a polling loop differs from run to run.
        self.rows.append((*what, None if self.waiting else ms))

    def control(self, _, kind, request, value, index, data, size, ms):
        sent = C.string_at(data, size) if size and not kind & 0x80 else b""
        n = self.model.functions["control"](self.model.user, kind, request, value, index, data, size, ms)
        self.row("control", kind, request, value, index, size, sent, n, C.string_at(data, n) if n > 0 and kind & 0x80 else b"", ms=ms)
        return n

    def bulk(self, _, endpoint, data, size, actual, ms):
        sent = b"" if endpoint & 0x80 else C.string_at(data, size)
        n = self.model.functions["bulk"](self.model.user, endpoint, data, size, actual, ms)
        self.row("bulk", endpoint, size, sent, n, actual[0], C.string_at(data, actual[0]) if endpoint & 0x80 and not n else b"", ms=ms)
        return n

    def submit(self, _, endpoint, data, size, cookie, ms):
        n = self.model.functions["submit"](self.model.user, endpoint, data, size, cookie, ms)
        self.reads[cookie[0]] = data
        self.row("submit", endpoint, size, n, cookie[0], ms=ms)
        return n

    def finish(self, _, cookie, actual, ms):
        n = self.model.functions["finish"](self.model.user, cookie, actual, ms)
        self.row("finish", cookie, n, actual[0], b"" if n else C.string_at(self.reads.pop(cookie), actual[0]), ms=ms)
        return n

    def cancel(self, _, cookie):
        self.model.functions["cancel"](self.model.user, cookie)
        self.row("cancel", cookie)


class Side:
    """One library on one model."""
    def __init__(self, lib, model):
        self.lib, self.model, self.rec, self.b = lib, model, Recorder(model), PTR()
        self.cookies = []
        X.check(lib.xb_open_transport(C.byref(self.rec.transport), None, model_usb2[0], C.byref(self.b)))

    def close(self):
        for cookie, _ in self.cookies:
            self.lib.xb_sram_read_finish(self.b, cookie, 512)
        self.lib.xb_close(self.b)
        self.model.close()

    def call(self, name, *a):
        """Result, and what came back if it is 0; after an error the output has no defined content."""
        lib, b, m = self.lib, self.b, self.model
        if self.cookies and name in ("start", "read", "swrite", "dma"):
            # The Rust library refuses these while a bulk read waits, v0.1.0 sent the request.
            return self.call("finish"), self.call(name, *a)
        self.rec.waiting = name in ("fence", "dma")
        if name == "fault":
            return m.set(*a)
        if name == "poke":
            return m.poke(*a)
        if name == "device":
            return m.device_write(*a)
        if name == "fence":
            m.poke(1, 0, 0x800, struct.pack("<I", a[0]))
            return lib.xb_fence_wait(b, *a)
        if name in ("xread", "read"):
            size = a[-1]
            out = C.create_string_buffer(size or 1)
            rc = lib.xb_xdata_read(b, *a[:2], out, size) if name == "xread" else lib.xb_mem_read(b, a[0], out, size)
            return rc, out.raw if not rc else None
        if name == "xwrite":
            return lib.xb_xdata_write(b, *a[:2], a[2], len(a[2]))
        if name == "write":
            return lib.xb_mem_write(b, a[0], a[1], len(a[1]))
        if name == "tlp":
            value = X.U32(a[2])
            return lib.xb_tlp(b, a[0], a[1], C.byref(value), a[3]), value.value
        if name == "cread":
            value = X.U32(77)
            return lib.xb_cfg_read(b, *a, C.byref(value)), value.value
        if name == "cwrite":
            return lib.xb_cfg_write(b, *a)
        if name == "find":
            bus = C.c_uint(99)
            return lib.xb_pcie_find(b, C.byref(bus)), bus.value
        if name == "bars":
            bars = (X.Bar*6)()
            rc = lib.xb_pcie_bars(b, a[0], bars)
            return rc, [(x.address, x.size, x.flags, x.index) for x in bars] if not rc else None
        if name == "assign":
            bars = (X.Bar*6)(*(X.Bar(0, size, flags, i) for i, (size, flags) in enumerate(a[1])))
            rc = lib.xb_pcie_assign(b, a[0], bars, *a[2:])
            return rc, [x.address for x in bars] if not rc else None
        if name == "capability":
            at = C.c_uint(5)
            return lib.xb_pcie_capability(b, *a, C.byref(at)), at.value
        if name == "start":
            out, cookie = C.create_string_buffer(a[1] or 1), PTR()
            rc = lib.xb_sram_read_start(b, a[0], out, a[1], C.byref(cookie))
            if cookie:
                self.cookies.append((cookie, out))
            return rc, bool(cookie)
        if name == "finish":
            if not self.cookies:
                return None
            cookie, out = self.cookies.pop(0)
            rc = lib.xb_sram_read_finish(b, cookie, len(out))
            return rc, out.raw if not rc else None
        if name == "swrite":
            return lib.xb_sram_write(b, a[0], a[1], len(a[1]))
        if name == "configure":
            return lib.xb_dma_configure(b, C.byref(X.DmaConfig(*a)))
        if name == "dma":
            out = C.create_string_buffer(a[2], len(a[2])) if a[2] else None
            rc = lib.xb_dma_copy(b, a[0], a[1], out, len(a[2]))
            return rc, out.raw if out and not rc else None
        return getattr(lib, "xb_"+name)(b, *a)


model_usb2 = [0]
DATA = random.Random(0).randbytes(1 << 20)
SIZES = (0, 1, 3, 4, 8, 16, 60, 512, 516, 1024, 4096, 16384, 16896, 0x3fe00, 0x40000)


def data(r, size):
    at = r.randrange(len(DATA)-size)
    return DATA[at:at+size]


def place(r):
    """An address, most of them good."""
    base, size = r.choice(((BARS[0], 0x400000), (BARS[2], 0x2000), (BARS[3], 0x8000), (DRAM, 8 << 20), (LISTS, 0x400000), (0x200000, 0x80000),
                           (0x820000, 4096), (0x822000, 4096)))
    at = r.choice((0, 0, 4, 12, 16, size-4, size, r.randrange(size) & ~3))
    return base+at+r.choice((0,)*8+(1, 2, 3, -4))


def copy(r):
    """A copy with the eDMA. Version 0.1.0 reads every second part through the second half, which this one never does."""
    to_host = r.randrange(2)
    sizes = (0, 1, 4, 511, 512, 513, 16384, 261631, 261632)+(() if to_host else (261633, 0x40000, 0x90001))
    return ("dma", to_host, DRAM+r.randrange(4096), data(r, r.choice(sizes)))


def steps(r, bus, nvme):
    """A random program for the library."""
    def config(trigger=None):
        registers, lists = BARS[2], BARS[0]
        c = [registers, 0x2000, lists, LISTS, 0x400000, LISTS+0x3ff000, r.randrange(2) if trigger is None else trigger, r.randrange(4)]
        if not r.randrange(6):
            c[r.randrange(8)] = r.choice((0, 1, 2, 4, 7, 0x100, 0x9fc, 0xa00, 592, 591, LISTS+72, LISTS+64, LISTS+80, LISTS+0x3ffe00, LISTS+0x3ffe10, (1 << 64)-4))
            c[6], c[7] = c[6] % 5, c[7] % (1 << 32)
        return ("configure", *c)
    ops = [lambda: ("tlp", r.choice((4, 5, 0x44, 0x45, 0x20, 0x60, 0x20, 0x60, r.randrange(256))), place(r), r.getrandbits(32), r.randrange(6)),
           lambda: ("cread", r.choice((bus, bus, 0, 1, bus+1, 255, 256)), r.choice((0,)*9+(1, 32)), r.choice((0,)*9+(1, 8)),
                    r.choice((0, 4, 8, 0xe, 0x10, 0x18, 0x34, 0x50, 0x100, 4095, 4096, r.randrange(4096))), r.choice((1, 2, 4, 4, 4, 0, 3, 5))),
           lambda: ("cwrite", r.choice((bus, bus, 0, 1)), 0, 0, r.choice((4, 6, 0x34, 0x40, 0x50, 0x54, 0x100, 0x104)), r.choice((1, 2, 4)), r.getrandbits(32)),
           lambda: ("poke", 5, bus, r.choice((0x34, 0x50, 0x51, 0x54, 0x100, 0x102, 0x103)), r.choice((b"\x50", b"\x54\x40", b"\0", b"\xff"*4, b"\x10\0"))),
           lambda: ("poke", 5, r.randrange(bus), 0x18, r.choice((b"\0\1\4", b"\1\1\1", b"\xff\2\xff", b"\0\0\0", b"\0\2\2", b"\5\3\4"))),
           lambda: ("poke", 5, r.randrange(bus+1), r.choice((0x0e, 0x0e, 0, 4)), r.choice((b"\1", b"\1", b"\0", b"\x81", b"\2"))),
           lambda: ("find",), lambda: ("find",),
           lambda: ("bars", r.choice((bus, bus, bus, 0, 300))),
           lambda: ("assign", bus, [(0x400000, 12), (0, 0), (0x2000, 0), (0x8000, 8), (0x40, 1), (0, 0)], X.MMIO, X.PREFETCH),
           lambda: ("assign", bus, [(r.choice((0, 0, 16, 4096, 1 << 20, 1 << 31, 1 << 32, 1 << 35, 1 << 36, 1 << 63, 12288)),
                                     r.choice((0, 1, 8) if i == 5 else (0, 1, 4, 8, 12))) for i in range(6)],
                    r.choice((X.MMIO, X.MMIO, 0, 1 << 32, (1 << 64)-1)), r.choice((X.PREFETCH, X.PREFETCH, (1 << 36)-4096, (1 << 64)-4096))),
           lambda: ("pcie_route", r.choice((bus, bus, bus, 0, 1, 5, 300))),
           lambda: ("pcie_master", bus, r.choice((0, 1, 1, 1))),
           lambda: ("capability", bus, r.choice((5, 0xb, 1, 0x1234)), r.randrange(2)),
           lambda: ("xread", r.choice((0, 0, 0, 1, 2)), r.choice((0xb450, 0xf000, 0xa000, 0xb800, 0xafff, 0xb7f0, 0xc7ff, r.randrange(65536), 65535)), r.choice((0, 1, 2, 4, 64, 65, 511, 512, 513, 1200, 4096))),
           lambda: ("xwrite", r.choice((0, 0, 0, 1, 2)), r.choice((0xa800, 0xf000, 0xb800, 0xa000, 65535, r.randrange(65536))), data(r, r.choice((0, 1, 2, 5, 32)))),
           lambda: ("read", place(r), r.choice(SIZES)), lambda: ("read", place(r), r.choice(SIZES)),
           lambda: ("write", place(r), data(r, r.choice(SIZES))),
           lambda: ("write", place(r), data(r, r.choice((4, 64, 4096, 0x40000, 0x40004, 0x80000)))),
           lambda: ("swrite", r.choice((0, 0x4000, 0x40000, 0x7c000, 0x80000, 1, 0x200)), data(r, r.choice((0, 511, 512, 1024, 0x4000, 0x4200, 0x40000, 0x40200)))),
           lambda: ("start", *r.choice(((0, 512), (0, 512), (0, 1024), (0x4000, 512), (0x4000, 1024), (0, 0x40000), (0, 0), (0, 100), (0, 0x40200), (0x80000, 512), (1, 512)))),
           lambda: ("device", r.choice((0x200000, 0x204000, 0x240000, 0x820800)), data(r, r.choice((4, 512, 1024)))),
           lambda: ("device", r.choice((0x82200c, 0x82200c, 0x822000)), r.choice((bytes(4), bytes(4), bytes(14)+b"\1\0", b"abcd"))),
           lambda: ("finish",), lambda: ("finish",),
           lambda: ("fence", r.getrandbits(32), r.choice((0, 1000, 60000, 60001))),
           lambda: ("set_timeout", r.choice((0, 5, 7, 50, 60001))),
           lambda: ("pcie_power", r.randrange(2), int(not r.randrange(6))) if not r.randrange(4) else ("pcie_power", 1, 0),
           lambda: ("product",), lambda: ("speed",),
           lambda: ("fault", "completion_status", r.choice((0, 0, 0, 1, 4))), lambda: ("fault", "completion_status", 0),
           lambda: ("fault", "firmware_status", r.choice((0, 0, 0, 1, 255))), lambda: ("fault", "firmware_status", 0),
           lambda: ("fault", r.choice(("short_next", "short_bulk_next", "short_in_next", "timeout_next")), 1) if not r.randrange(5) else ("speed",),
           lambda: ("fault", "starting", r.randrange(3))]
    dma = [lambda: config(), lambda: config(phase), lambda: ("pcie_master", bus, 1),
           lambda: copy(r),
           lambda: ("dma", r.choice((0, 1, 2)), r.choice((LISTS+0x3ff000, LISTS+0x3fefff, 0, (1 << 64)-1, DRAM+(8 << 20)-3)), data(r, r.choice((1, 4, 512)))),
           lambda: ("fault", r.choice(("abort_dma", "link_down", "fail_doorbell")), r.randrange(2)) if not r.randrange(5) else ("speed",)]
    phase = int(isinstance(nvme, tuple) and nvme[1])
    out = [("find",), ("assign", bus, [(0x400000, 12), (0, 0), (0x2000, 0), (0x8000, 8), (0x40, 1), (0, 0)], X.MMIO, X.PREFETCH)]
    kind = r.randrange(3)
    if kind == 1:
        out += [("pcie_master", bus, 1), config(phase)]
    for _ in range(args.steps):
        out.append(r.choice(dma*(6 if kind == 1 else 1)+ops if kind else ops)())
    return out


def squeeze(rows):
    """Without the repetitions of a polling loop that ran until the time was up; their number differs from run to run."""
    out = []
    for row in rows:
        out.append(row)
        if len(out) > 5 and out[-6:-4] == out[-4:-2] == out[-2:]:
            del out[-2:]
    return out


def different(what, a, b):
    for i, (x, y) in enumerate(zip(a, b)):
        if x != y:
            return f"{what} {i}: {str(x)[:300]} against {str(y)[:300]}"
    return f"{what}: {len(a)} against {len(b)}"


def libraries():
    requests = calls = 0
    for run in range(args.runs):
        r = random.Random(args.seed*1000003+run)
        bus, usb2, phase = r.choice((2, 2, 4, 1, 3)), r.randrange(2), r.randrange(2)
        model_usb2[0] = usb2
        sides = {(l, m.__name__): Side(lib, m(0, usb2, phase, bus)) for l, lib in libs.items() for m in (Python, Rust)}
        first, *others = sides.items()
        for number, step in enumerate(steps(r, bus, (0, phase))):
            calls += 1
            results = {k: s.call(*step) for k, s in sides.items()}
            for s in sides.values():
                s.rec.rows = squeeze(s.rec.rows)
            for key, side in others:
                where = f"run {run} step {number} {str(step)[:200]}: {first[0]} and {key}"
                if side.rec.rows != first[1].rec.rows:
                    sys.exit(f"{where}: {different('request', first[1].rec.rows, side.rec.rows)}")
                if results[key] != results[first[0]]:
                    sys.exit(f"{where}: result {str(results[first[0]])[:300]} against {str(results[key])[:300]}")
            requests += len(first[1].rec.rows)
            for s in sides.values():
                s.rec.rows.clear()
        text, state = squeeze(first[1].model.text().splitlines()), first[1].model.state()
        for key, side in others:
            log = squeeze(side.model.text().splitlines())
            if log != text:
                sys.exit(f"run {run}: {first[0]} and {key}: {different('log', text, log)}")
            if side.model.state() != state:
                sys.exit(f"run {run}: {first[0]} and {key}: memory {[k for k, v in side.model.state().items() if v != state[k]]}")
        for s in sides.values():
            s.close()
    print(f"libraries: {args.runs} runs, {calls} calls, {requests} USB requests: equal")


def requests(r, m, bus, nvme):
    """One random USB request to a model, or something that happens inside the dock; mostly valid ones."""
    wild = not r.randrange(12)
    if wild:
        return ("control", r.choice((0xc0, 0x40, 0x41, 0x80, 0)), r.choice((0xe4, 0xe5, 0xf0, 0xf1, 0xf2, 0xf3, r.randrange(256))), r.getrandbits(16), r.getrandbits(16),
                data(r, r.choice((0, 0, 8, 12, 12, 13, 64, 600))))
    if m.stream and r.randrange(4):
        mode, _, length = m.stream
        size = length if r.randrange(8) else length+4
        return ("bulk", 2 if mode == 1 else 0x81, data(r, min(size, 1 << 19)))
    if m.f2 and r.randrange(3):
        f = m.f2
        if f["incoming"]:
            return r.choice((("device", 0x200000+f["offset"], data(r, min(f["size"], 512))), ("device", 0x82200c, bytes(4)), ("device", 0x822000, bytes(14)+b"\1\0"),
                             ("bulk", 0x81, bytes(f["size"])), ("submit", 0x81, bytes(f["size"])), ("finish",), ("cancel",)))
        return ("bulk", 2, data(r, f["size"]))

    def packet(kind, address, word=0, be=15, mode=0):
        return ("control", 0x40, 0xf0, kind | be << 8, mode, struct.pack("<QI", address % (1 << 64), word))
    near = place(r)
    if r.randrange(10):
        near &= ~3
    bdf = r.choice((bus, bus, bus, 0, 1, bus+1)) << 24 | (0 if r.randrange(15) else 1 << 16)
    edma = BARS[2]+r.choice((0xc, 0x2c, 0x10, 0x30, 0x10, 0x30, 0x200, 0x300, 0x208, 0x308, 0x20c, 0x30c, 0x210, 0x310, 0x214, 0x314, 0x218, 0x318, 0x21c, 0x31c))
    regs = BARS[2] if not nvme else X.MMIO
    options = [lambda: ("control", 0xc0, 0xe4, r.choice((0xb450, 0xf000, 0xefff, 0xa000, 0xb800, 0xb7ff, 65535, r.randrange(65536))), r.choice((0, 0, 0, 0x100, 0x200, 0x55)), bytes(r.choice((0, 1, 4, 64, 65, 512, 513)))),
               lambda: ("control", 0x40, 0xe5, r.choice((0xf000, 0xa800, 0xb80c, r.randrange(65536))), r.choice((0, 0x100, 0x200)) | r.randrange(256), b""),
               lambda: ("control", 0xc0, 0xf0, 0, 0, bytes(r.choice((8, 8, 8, 7)))),
               lambda: packet(0x20, near, be=r.choice((15, 15, 1, 0))),
               lambda: packet(0x60, near, r.getrandbits(32), r.choice((15, 15, 15, 1, 6, 8, 0, 16, 31))),
               lambda: packet(5 if bdf >> 24 else 4, bdf | r.choice((0, 4, 0x10, 0x14, 0x18, 0x1c, 0x20, 0x24, 0x34, 0x100, 0xffc, 2))),
               lambda: packet(0x45, bdf | r.choice((0x10, 0x14, 0x18, 0x1c, 0x20, 0x24)), 0xffffffff, r.choice((15, 15, 3))),
               lambda: packet(0x45, bus << 24 | 4, r.choice((0, 2, 6, 7)), 3),
               lambda: packet(0x45, bus << 24 | r.choice((0x40, 0x50, 0x2c)), r.getrandbits(32)),
               lambda: ("bars",), lambda: ("bars",),
               lambda: packet(r.choice((0x60, 0x20, 0x44)), near, r.choice((0, 1, 4, 128, 1024, 65536)), 15, r.choice((1, 2, 1, 2, 3))),
               lambda: packet(0x60, near, r.choice((1, 4, 128, 1024)), 15, 1), lambda: packet(0x20, near, r.choice((1, 4, 128, 1024)), 15, 2),
               lambda: ("control", 0x40, 0xf2, r.choice((1, 2, 32, 512, 0)) | r.choice((0, 0x8000)), r.choice((0, 0x100, 0x1000, 0x1010, 0x2000, 0x2110, 0x11f, 0x1f)), b""),
               lambda: ("control", 0x40, 0xf3, r.randrange(2), 0, b""),
               lambda: ("bulk", r.choice((2, 0x81, 3)), bytes(r.choice((4, 512)))),
               lambda: ("device", near, data(r, r.choice((1, 4, 16, 64)))),
               lambda: ("fault", r.choice(("short_next", "short_bulk_next", "short_in_next", "timeout_next")), r.randrange(2)),
               lambda: ("fault", r.choice(("completion_status", "firmware_status", "starting")), r.choice((0, 0, 0, 1, 2)))]
    if nvme:
        options += [lambda: packet(0x60, regs+r.choice((0x14, 0x14, 0x24, 0x28, 0x2c, 0x30, 0x34, 0x1000, 0x1000, 0x1000)),
                                   r.choice((0, 1, 1, 0x460001, 0x460001, 0x460001, 0x450001, 0x10001, 0x204000, 0x820000, 0x820000, 0x822000, 0x200004))),
                    lambda: ("identify",), lambda: ("identify",),
                    lambda: ("fault", "status", r.choice((0, 0, 0xb))), lambda: ("fault", "silent", int(not r.randrange(4)))]*3
    else:
        options += [lambda: packet(0x60, edma, r.choice((0, 1, 1, 2, 3, 4, 512, 0x300, 0x80000000, 0x80000001, 0x200000, 0x204000, DRAM >> 32, LISTS, 0x240000, 0x18))),
                    lambda: ("copy",), lambda: ("copy",), lambda: ("copy",), lambda: packet(0x20, BARS[2]+r.choice((0x200, 0x300))),
                    lambda: ("fault", r.choice(("stall_dma", "abort_dma", "stopped_with_residual", "link_down", "fail_doorbell")), int(not r.randrange(4)))]*2
    return r.choice(options)()


def expand(r, step, bus, nvme):
    """The requests of one step of a random program for the models."""
    def packet(kind, address, word=0, be=15):
        return ("control", 0x40, 0xf0, kind | be << 8, 0, struct.pack("<QI", address, word))
    if step[0] == "bars":
        values = (X.MMIO, 0) if nvme else (0, 8, BARS[2], BARS[3], 0, 0)
        route = [packet(0x44 | bool(i), i << 24 | 0x18, (i+1) << 8 | bus << 16) for i in range(bus)]
        return route+[packet(0x45, bus << 24 | 0x10+4*i, v) for i, v in enumerate(values)]+[packet(0x45, bus << 24 | 4, 6, 3)]
    if step[0] == "identify":
        entry = bytearray(64)
        entry[0], entry[2], entry[40] = r.choice((6, 6, 6, 2)), r.randrange(256), 1
        entry[24:32] = struct.pack("<Q", r.choice((0x200000, 0x240000, 0x27f800)))
        regs = X.MMIO
        return expand(r, ("bars",), bus, nvme)+[packet(0x60, regs+a, v) for a, v in ((0x14, 0), (0x24, 0x10001), (0x28, 0x204000), (0x2c, 0), (0x30, 0x820000), (0x34, 0))] \
            + [("device", 0x204000, bytes(entry)), packet(0x60, regs+0x14, 0x460001), packet(0x60, regs+0x1000, 1)]
    if step[0] == "copy":
        read, channel = r.randrange(2), r.randrange(5)
        ch = BARS[2]+(0x300 if read else 0x200)+channel % 4*0x200
        dock, card = 0x200000+r.choice((0, 0x4000, 0x40000)), DRAM+r.randrange(8192)
        source, target, size = (dock, card) if read else (card, dock), None, r.choice((0, 1, 512, 1024, 4096))
        source, target = source
        image = struct.pack("<IIIQQQ", 0, 0, size, source, target, 0)
        out = []
        if r.randrange(2):
            count = r.choice((1, 2, 3, 40))
            entries = [struct.pack("<IIQQ", r.choice((1,)*20+(0, 3, 9)), 16, source+16*i, target+16*i) for i in range(count)]
            out.append(("device", LISTS, b"".join(entries)+bytes(24)))
            image = struct.pack("<IIIQQQ", r.choice((0x300, 0x300, 0x200)), 0, 0, 0, 0, LISTS)
        out += [("device", ch, image), packet(0x60, BARS[2]+(0x2c if read else 0xc), 1), packet(0x60, BARS[2]+(0x30 if read else 0x10), channel), packet(0x20, ch)]
        return out
    return [step]


def changed(step):
    """Requests that the model of version 0.1.0 answers in another way than a real dock: a bulk read at the second half, the
    register of the packet count, and the one that shows an active transfer."""
    if step[0] != "control":
        return False
    _, kind, request, value, index, buffer = step
    return (request == 0xf2 and value & 0x8000 and index & 0xff >= 16) or (request == 0xe5 and value == 0x9094) \
        or (request == 0xe4 and value <= 0xc450 < value+len(buffer))


def models():
    count = 0
    for run in range(args.runs):
        r = random.Random(args.seed*7919+run)
        nvme = r.randrange(3) == 0
        bus, usb2, phase = 2 if nvme else r.choice((2, 4)), 0 if nvme else r.randrange(2), 0 if nvme else r.randrange(2)
        sides = [Python(int(nvme), usb2, phase, bus), Rust(int(nvme), usb2, phase, bus)]
        tickets = []
        program = [("bars",)]
        for number in range(args.steps*3):
            step = program.pop(0) if program else requests(r, sides[0].m, bus, nvme)
            program = expand(r, step, bus, nvme)+program if step[0] in ("bars", "identify", "copy") else program
            if step[0] in ("bars", "identify", "copy") or changed(step):
                continue
            count += 1
            answers, ticket = [], tickets.pop(0) if step[0] in ("finish", "cancel") and tickets else None
            if step[0] in ("finish", "cancel") and ticket is None:
                continue
            for i, side in enumerate(sides):
                f, u = side.functions, side.user
                if step[0] == "fault":
                    answers.append(side.set(*step[1:]))
                elif step[0] == "device":
                    answers.append(side.device_write(*step[1:]))
                elif step[0] == "control":
                    buffer = C.create_string_buffer(step[5], len(step[5]) or 1)
                    n = f["control"](u, *step[1:5], C.addressof(buffer), len(step[5]), 1000)
                    answers.append((n, buffer.raw))
                elif step[0] in ("bulk", "submit"):
                    buffer = C.create_string_buffer(step[2], len(step[2]))
                    if step[0] == "bulk":
                        actual = SZ()
                        n = f["bulk"](u, step[1], C.addressof(buffer), len(step[2]), C.pointer(actual), 1000)
                        answers.append((n, actual.value, buffer.raw))
                    else:
                        cookie = PTR()
                        n = f["submit"](u, step[1], C.addressof(buffer), len(step[2]), C.pointer(cookie), 1000)
                        answers.append((n, cookie.value))
                        if i == 0:
                            tickets.append([])
                        tickets[-1].append((cookie, buffer))
                else:
                    cookie, buffer = ticket[i]
                    actual = SZ()
                    if step[0] == "finish":
                        n = f["finish"](u, cookie, C.pointer(actual), 1000)
                        answers.append((n, actual.value, buffer.raw))
                    else:
                        answers.append(f["cancel"](u, cookie))
            a, b = answers
            if a != b:
                sys.exit(f"models: run {run} step {number} {str(step)[:300]}: {str(a)[:300]} against {str(b)[:300]}\n{sides[0].m.errors[-1:]}\n{sides[1].text().splitlines()[-2:]}")
        if sides[0].text() != sides[1].text():
            sys.exit(f"models: run {run}: {different('log', *(s.text().splitlines() for s in sides))}")
        a, b = (s.state() for s in sides)
        if a != b:
            sys.exit(f"models: run {run}: memory {[k for k in a if a[k] != b[k]]}")
        sides[1].close()
    print(f"models: {args.runs} runs, {count} requests: equal")


def programs():
    old, new = args.old, args.bin
    tool = [("xbctl", ["--emulator", *a]) for a in (["info"], ["up"], ["config"], ["bars"], ["sram"], ["--emulator-bus", "4", "config"], ["--emulator-bus", "4", "bars"],
            ["peek", "0", "0"], ["peek", "0", "0x3ffffc"], ["peek", "3", "0b100"], ["poke", "3", "0x10", "0x12345678"], ["poke", "3", "0x10", "0x100000000"], ["peek", "4", "0"],
            ["peek", "1", "0"], ["peek", "6", "0"], ["peek", "2", "2"], ["peek", "2", "0x2000"], ["peek", "2", "-4"], ["peek", "2", "x"], ["peek", "2"], ["latency", "0"], ["nonsense"])]
    tool += [("xbctl", a) for a in (["info"], ["--emulator", "-d", "1:2", "info"], [], ["--emulator"], ["--help"])]
    examples = [("config_space", ["--emulator"]), ("bar", ["--emulator", "2", "0x200", "32"]), ("bar", ["--emulator", "0"]), ("bar", ["--emulator", "3", "4", "20"]), ("bar", ["--emulator", "4"]),
                ("bar", ["--emulator", "2", "0x1ffc", "8"]), ("bar", ["--emulator", "7"]), ("bar", ["2"]), ("nvme_identify", ["--emulator"]), ("nvme_identify", [])]
    for name, a in tool+examples:
        python = old/"tools"/name if name == "xbctl" else old/"examples"/(name+".py")
        rust = new/name if name == "xbctl" else new/"examples"/name
        env = {"XBRIDGE_LIBRARY": args.old_library, "PATH": "/usr/bin:/bin"}
        x = subprocess.run([sys.executable, python, *a], capture_output=True, text=True, env=env, timeout=60)
        y = subprocess.run([rust, *a], capture_output=True, text=True, timeout=60)
        if x.returncode != y.returncode or x.stdout != y.stdout and "--help" not in a:
            sys.exit(f"{name} {a}: {x.returncode} {x.stdout}{x.stderr}\nagainst {y.returncode} {y.stdout}{y.stderr}")
    print(f"programs: {len(tool+examples)} calls: equal")


libraries()
models()
programs()
