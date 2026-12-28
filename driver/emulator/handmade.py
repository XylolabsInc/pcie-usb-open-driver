# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Software model of a dock with the open firmware and of a PCIe device behind it.

It answers the USB requests of the firmware and checks their order and ranges.  It does not run the firmware, and its
timing says nothing about a real dock.  The device is made up: 1234:0001, BAR0 is a window into its memory, BAR2 has the
registers of a DesignWare eDMA, BAR3 is 32 KiB of memory and BAR4 an I/O BAR.
"""
import ctypes as C
import errno
import struct
from xbridge import Transport, CONTROL, BULK, SUBMIT, FINISH, CANCEL, CLOSE


class ProtocolError(Exception):
    pass


class Handmade:
    DRAM = 0x2000000000
    LISTS = 0x40000000  # what BAR0 shows
    ENDPOINT_BUS = 4  # behind a PCIe switch; 2 for a card in the slot of a UT3G
    IDENTITY, REVISION, CLASS = 0x00011234, 1, 0x120000
    BAR_SIZES = (0x400000, 0, 0x2000, 0x8000, 0x40, 0)
    BAR_FLAGS = (12, 0, 0, 8, 1, 0)  # BAR0 64-bit prefetchable, BAR3 32-bit prefetchable, BAR4 I/O

    def __init__(self, *, usb2=False, dram_size=8*1024*1024, trigger="dword", endpoint_bus=None):
        if trigger not in ("dword", "phase"):
            raise ValueError("unknown trigger rule")
        self.usb2, self.trigger = usb2, trigger
        self.ENDPOINT_BUS = endpoint_bus or self.ENDPOINT_BUS
        self.sram, self.sys, self.cq = bytearray(0x80000), bytearray(4096), bytearray(4096)
        self.xdata = [bytearray(65536) for _ in range(2)]
        self.xdata[0][0xb450] = 0x78
        self.config = [bytearray(4096) for _ in range(self.ENDPOINT_BUS + 1)]
        for bus in range(self.ENDPOINT_BUS + 1):
            struct.pack_into("<I", self.config[bus], 0, 0x24641b21)
            struct.pack_into("<H", self.config[bus], 4, 6)
            self.config[bus][0x0e] = bus < self.ENDPOINT_BUS
        self._setup_endpoint(dram_size)
        self.probing = set()
        self.stream, self.f2 = None, None
        self.completion = bytes(8)
        self.log, self.errors = [], []
        self.pending, self.next_cookie = {}, 1
        self.short_next, self.timeout_next, self.completion_status = False, False, 0
        self.short_bulk_next = self.short_in_next = False
        self.firmware_status = 0
        self.jobs = {}
        self.stall_dma = self.abort_dma = self.stopped_with_residual = self.link_down = False
        self.fail_doorbell = False
        self.starting = 0  # so many config requests are answered with "retry"
        self.callbacks = [CONTROL(self.control), BULK(self.bulk), SUBMIT(self.submit),
                          FINISH(self.finish), CANCEL(self.cancel), CLOSE(lambda _: None)]
        self.transport = Transport(*self.callbacks)

    def _setup_endpoint(self, dram_size):
        self.dram = bytearray(dram_size)
        self.bar_sizes, self.bar_flags = list(self.BAR_SIZES), list(self.BAR_FLAGS)
        self.bar_data = [bytearray(n) for n in self.bar_sizes]
        endpoint = self.config[self.ENDPOINT_BUS]
        struct.pack_into("<IH", endpoint, 0, self.IDENTITY, 0)
        struct.pack_into("<I", endpoint, 8, self.CLASS << 8 | self.REVISION)
        endpoint[6] = 16
        endpoint[0x34] = 0x50
        struct.pack_into("<I", endpoint, 0x50, 5)  # MSI capability
        struct.pack_into("<I", endpoint, 0x100, 0x0001000b)  # vendor-specific extended capability
        for bar, flags in enumerate(self.bar_flags):
            struct.pack_into("<I", endpoint, 0x10+4*bar, flags)

    def require(self, condition, message):
        if not condition:
            raise ProtocolError(message)

    def require_master(self):
        self.require(struct.unpack_from("<H", self.config[self.ENDPOINT_BUS], 4)[0] & 4, "bus mastering is off")

    def cfg(self, address, write=None, be=15):
        bus, dev, fn, reg = address >> 24, (address >> 19) & 31, (address >> 16) & 7, address & 4095
        self.require(bus <= self.ENDPOINT_BUS and dev == fn == 0 and reg % 4 == 0, "unknown PCI function")
        if bus:
            for parent in range(bus):
                buses = struct.unpack_from("<I", self.config[parent], 0x18)[0]
                self.require((buses >> 8) & 255 == parent+1 and (buses >> 16) & 255 >= bus, "unrouted bus")
        data = self.config[bus]
        if bus == self.ENDPOINT_BUS and 0x10 <= reg < 0x28:
            bar = (reg-0x10)//4
            if write == 0xffffffff and be == 15:
                self.require(not (struct.unpack_from("<H", data, 4)[0] & 7), "BAR probe with decoding enabled")
                self.probing.add(bar)
                return 0
            if write is None and bar in self.probing:
                if bar and self.bar_flags[bar-1] & 6 == 4:
                    return ((-self.bar_sizes[bar-1]) >> 32) & 0xffffffff
                size = self.bar_sizes[bar]
                return ((-size) & (0xfffc if self.bar_flags[bar] & 1 else 0xfffffff0) | self.bar_flags[bar]) if size else 0
            self.probing.discard(bar)
        if write is not None:
            for i in range(4):
                if be & (1 << i):
                    data[reg+i] = (write >> (i*8)) & 255
        return struct.unpack_from("<I", data, reg)[0]

    def bridge_mapping(self, address, size):
        for base, data in ((0x200000, self.sram), (0x820000, self.sys), (0x822000, self.cq)):
            if base <= address and size <= len(data)-(address-base):
                return data, address-base
        return None

    def bar_mapping(self, address, size):
        if struct.unpack_from("<H", self.config[self.ENDPOINT_BUS], 4)[0] & 2:
            for bar, aperture in enumerate(self.bar_sizes):
                if not aperture or self.bar_flags[bar] & 1:
                    continue
                base = struct.unpack_from("<I", self.config[self.ENDPOINT_BUS], 0x10+4*bar)[0] & ~15
                if self.bar_flags[bar] & 6 == 4:
                    base |= struct.unpack_from("<I", self.config[self.ENDPOINT_BUS], 0x14+4*bar)[0] << 32
                if base <= address and size <= aperture-(address-base):
                    return bar, address-base
        return None

    def mapping(self, address, size):
        self.require(size >= 0 and address >= 0, "negative range")
        bridge = self.bridge_mapping(address, size)
        if bridge is not None:
            return bridge
        for base, data in ((self.DRAM, self.dram), (self.LISTS, self.bar_data[0])):
            if base <= address and size <= len(data)-(address-base):
                return data, address-base
        bar = self.bar_mapping(address, size)
        if bar is not None:
            index, offset = bar
            return self.bar_data[index], offset
        raise ProtocolError(f"unmapped memory {address:#x}+{size:#x}")

    def read_memory(self, address, size):
        data, offset = self.mapping(address, size)
        if data is self.bar_data[2]:
            self.progress()
            if self.link_down:
                return b"\xff"*size
        return bytes(data[offset:offset+size])

    def write_memory(self, address, value, *, device=False):
        data, offset = self.mapping(address, len(value))
        if device and self.f2 and self.f2["incoming"]:
            f = self.f2
            if data is self.sram:
                self.require(f["offset"] <= offset and offset+len(value) <= f["offset"]+f["size"], "DMA outside armed SRAM half")
                f["written"] += len(value)
            elif data is self.cq:
                # A zero word at +12, or an NVMe completion entry with its phase bit.
                valid = (offset == 12 and bytes(value) == bytes(4)) if self.trigger == "dword" else (
                    offset == 0 and len(value) == 16 and value[14] & 1)
                self.require(valid, "trigger does not match selected rule")
                self.require(f["written"] > 0, "trigger before payload")
                f["trigger"] = True
                self.log.append(("trigger", self.trigger))
            else:
                self.require(data is not self.sys, "bridge signal write collides with armed IN")
        data[offset:offset+len(value)] = value
        self.endpoint_write(data, offset, value)

    def endpoint_write(self, data, offset, value):
        if data is self.bar_data[2] and offset in (0x10, 0x30) and len(value) == 4:
            bell = int.from_bytes(value, "little")
            read, channel = offset == 0x30, bell & 7
            self.require(channel < 4, "invalid DMA channel")
            ch = (0x300 if read else 0x200)+channel*0x200
            if bell & 0x80000000:
                self.jobs.pop((read, channel), None)
                struct.pack_into("<I", data, ch, 3 << 5)
                self.log.append(("dma_stop", read, channel))
                return
            self.require(struct.unpack_from("<I", data, 0x2c if read else 0xc)[0] & 1, "DMA engine disabled")
            self.require((read, channel) not in self.jobs, "busy DMA channel")
            control = struct.unpack_from("<I", data, ch)[0]
            self.require(not control & 0x18, "unexpected DMA interrupts")
            self.jobs[read, channel] = ch
            struct.pack_into("<I", data, ch, (control & ~0x60) | 0x20)
            self.log.append(("dma_start", read, channel))

    def progress(self):
        # A job ends when the host polls or waits, so the host can fill the other half of the buffer before that.
        if self.stall_dma:
            return
        regs = self.bar_data[2]
        for (read, channel), ch in list(self.jobs.items()):
            ctrl, _, length, source, destination, pointer = struct.unpack_from("<IIIQQQ", regs, ch)
            if self.stopped_with_residual:
                struct.pack_into("<I", regs, ch, (ctrl & ~0x60) | 0x60)
                continue
            try:
                self.require(not self.abort_dma, "injected eDMA abort")
                self.require_master()
                if ctrl & 0x200:
                    self.require(ctrl & 0x100, "initial consumer cycle")
                    for _ in range(32):
                        flags, n, src, dst = struct.unpack("<IIQQ", self.read_memory(pointer, 24))
                        if not flags & 1:
                            break
                        self.require(not flags & 0x18 and not flags & 6 and n, "invalid linked-list descriptor")
                        self.write_memory(dst, self.read_memory(src, n), device=True)
                        pointer += 24
                    else:
                        raise ProtocolError("unterminated linked list")
                else:
                    self.require(length > 0, "zero DMA length")
                    self.write_memory(destination, self.read_memory(source, length), device=True)
                struct.pack_into("<I", regs, ch+8, 0)
                struct.pack_into("<I", regs, ch, (ctrl & ~0x60) | 0x60)
                self.log.append(("dma_done", read, channel))
            except ProtocolError as error:
                struct.pack_into("<I", regs, ch, (ctrl & ~0x60) | 0x40)
                self.errors.append(str(error))
            self.jobs.pop((read, channel), None)

    def _control(self, kind, req, value, index, data, size):
        self.log.append(("control", kind, req, value, index, size))
        if self.timeout_next:
            self.timeout_next = False
            return -errno.ETIMEDOUT
        # E4 reads the memory of the dock's processor, E5 writes one byte of it.
        if kind == 0xc0 and req == 0xe4:
            self.require(index >> 8 < 2, "invalid XDATA bank")
            n = min(size, 64 if self.usb2 else 512)
            address = value
            alias = ((0xa000, self.sys), (0xb800, self.cq), (0xf000, memoryview(self.sram)[:4096]))
            self.require(address+n <= 65536, "XDATA read overflow")
            value_bytes = bytearray()
            for a in range(address, address+n):
                source, offset = self.xdata[index >> 8], a
                if not index >> 8:
                    for base, area in alias:
                        if base <= a < base+len(area):
                            source, offset = area, a-base
                            break
                value_bytes.append(source[offset])
            C.memmove(data, bytes(value_bytes), n)
            return n
        if kind == 0x40 and req == 0xe5:
            self.require(size == 0 and index >> 8 < 2, "invalid E5 data stage")
            source, offset = self.xdata[index >> 8], value
            if not index >> 8:
                for base, area in ((0xa000, self.sys), (0xb800, self.cq), (0xf000, memoryview(self.sram)[:4096])):
                    if base <= value < base+len(area):
                        source, offset = area, value-base
                        break
            source[offset] = index & 255
            return 0
        # F0: address and data out, then the completion in.
        if req == 0xf0:
            if kind == 0xc0:
                self.require(size == 8, "wrong completion length")
                C.memmove(data, self.completion, 8)
                return 8
            self.require(kind == 0x40 and size == 12, "wrong TLP payload")
            address, word = struct.unpack("<QI", C.string_at(data, size))
            mode, fmt, be = index & 3, value & 255, value >> 8
            self.require(address % 4 == 0 and be & 15 and not be & ~15, "invalid TLP alignment/BE")
            if mode:
                self.require(mode in (1, 2) and fmt == (0x60 if mode == 1 else 0x20), "invalid stream")
                self.stream = [mode, address, word*4] if word else None
            else:
                write, result, status = bool(fmt & 0x40), 0, self.completion_status
                if fmt in (4, 5, 0x44, 0x45) and address >> 24 == self.ENDPOINT_BUS and self.starting:
                    self.starting -= 1
                    status = 2
                elif fmt in (4, 5, 0x44, 0x45):
                    result = self.cfg(address, word if write else None, be)
                elif fmt in (0x20, 0x60):
                    if write:
                        if self.fail_doorbell and self.mapping(address, 4)[0] is self.bar_data[2] and self.mapping(address, 4)[1] in (0x10, 0x30):
                            self.fail_doorbell = False
                            return -errno.EIO
                        value_bytes = word.to_bytes(4, "little")
                        if be != 15:
                            old = bytearray(self.read_memory(address, 4))
                            for i in range(4):
                                if be & (1 << i):
                                    old[i] = value_bytes[i]
                            value_bytes = old
                        self.write_memory(address, value_bytes)
                    else:
                        result = int.from_bytes(self.read_memory(address, 4), "little")
                else:
                    raise ProtocolError("unknown TLP type")
                self.completion = struct.pack("<IBBBB", result, status << 5, 0, 0, self.firmware_status)
            return size
        # F2 arms a bulk transfer to or from the buffer.
        if kind == 0x40 and req == 0xf2:
            n, start, slots = (value & 0x7fff)*512, index & 255, index >> 8 or 1
            self.require(size == 0 and n and start+slots <= 32 and n <= slots*0x4000, "invalid F2 range")
            self.require(self.f2 is None, "F2 rearmed before completion")
            self.f2 = dict(incoming=bool(value & 0x8000), offset=start*0x4000, size=n, trigger=False, written=0)
            return 0
        if kind == 0x40 and req == 0xf3:
            self.require(size == 0, "F3 data stage")
            self.xdata[0][0xb450] = 0x78 if value & 1 else 0
            return 0
        raise ProtocolError("unknown USB request")

    def control(self, _user, kind, req, value, index, data, size, _timeout):
        try:
            result = self._control(kind, req, value, index, data, size)
            if self.short_next and result > 0:
                self.short_next = False
                return result-1
            return result
        except (ProtocolError, struct.error, ValueError) as error:
            self.errors.append(str(error))
            return -errno.EPROTO

    def _bulk(self, endpoint, data, size):
        self.log.append(("bulk", endpoint, size))
        if self.stream and endpoint == (2 if self.stream[0] == 1 else 0x81):
            mode, address, length = self.stream
            self.require(size == length, "stream length mismatch")
            if mode == 1:
                self.write_memory(address, C.string_at(data, size))
            else:
                C.memmove(data, self.read_memory(address, size), size)
            self.stream = None
        elif self.f2 and endpoint == (0x81 if self.f2["incoming"] else 2):
            f = self.f2
            self.require(size == f["size"], "F2 length mismatch")
            if f["incoming"]:
                if not f["trigger"]:
                    return -errno.ETIMEDOUT
                C.memmove(data, bytes(self.sram[f["offset"]:f["offset"]+size]), size)
            else:
                # An active H2D must retain its half until completion.
                for (read, _channel), ch in self.jobs.items():
                    if read:
                        length = struct.unpack_from("<I", self.bar_data[2], ch+8)[0]
                        source = struct.unpack_from("<Q", self.bar_data[2], ch+12)[0]-0x200000
                        self.require(f["offset"]+size <= source or source+length <= f["offset"], "SRAM half reused during DMA")
                self.sram[f["offset"]:f["offset"]+size] = C.string_at(data, size)
            self.f2 = None
        else:
            raise ProtocolError("unarmed bulk endpoint")
        return 0

    def bulk(self, _user, endpoint, data, size, actual, _timeout):
        try:
            if self.timeout_next:
                self.timeout_next = False
                return -errno.ETIMEDOUT
            result = self._bulk(endpoint, data, size)
            actual[0] = size if not result else 0
            if not result and (self.short_next or self.short_bulk_next or (self.short_in_next and endpoint == 0x81)):
                self.short_next = self.short_bulk_next = False
                if endpoint == 0x81:
                    self.short_in_next = False
                actual[0] = max(0, size-1)
            return result
        except (ProtocolError, ValueError, struct.error) as error:
            self.errors.append(str(error))
            return -errno.EPROTO

    def submit(self, _user, endpoint, data, size, cookie, _timeout):
        number = self.next_cookie
        self.next_cookie += 1
        self.pending[number] = (endpoint, data, size)
        cookie[0] = number
        self.log.append(("submit", endpoint, size))
        return 0

    def finish(self, _user, cookie, actual, timeout):
        endpoint, data, size = self.pending.pop(cookie)
        if endpoint == 0x81:
            self.progress()
        return self.bulk(None, endpoint, data, size, actual, timeout)

    def cancel(self, _user, cookie):
        self.pending.pop(cookie, None)
        self.log.append(("cancel",))
