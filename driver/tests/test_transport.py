# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
import ctypes as C
import errno
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT/"python"), str(ROOT/"emulator")]
from xbridge import Bridge, Bar, U32, library, check
from handmade import Handmade, ProtocolError


class InTheSlot:
    """Runs a test class again with the device on bus 2, as in the slot of a UT3G."""
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.addClassCleanup(setattr, Handmade, "ENDPOINT_BUS", Handmade.ENDPOINT_BUS)
        Handmade.ENDPOINT_BUS = 2


class TransportTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lib = library()

    def setUp(self):
        self.model = Handmade()
        self.bridge = Bridge(self.lib, emulator=self.model)
        self.b = self.bridge.handle
        self.bars = self.bridge.setup()

    def tearDown(self):
        self.bridge.close()

    def test_config_and_bar_restore(self):
        self.assertEqual(self.bridge.cfg_read(0), 0x00011234)
        self.assertEqual(self.bridge.cfg_read(8, 1), 1)
        before = bytes(self.model.config[self.model.ENDPOINT_BUS])
        bars = (Bar*6)()
        check(self.lib.xb_pcie_bars(self.b, self.bridge.bus, bars))
        self.assertEqual(bytes(self.model.config[self.model.ENDPOINT_BUS]), before)
        self.assertEqual([b.size for b in bars], self.model.bar_sizes)
        self.assertFalse(self.model.errors)

    def test_assigned_addresses(self):
        """BAR0 is 64-bit and prefetchable, BAR3 prefetchable but 32-bit, BAR4 is I/O and gets no address."""
        self.assertEqual([b.address for b in self.bars], [0x800000000, 0, 0x10000000, 0x10008000, 0, 0])
        self.assertEqual([hex(self.bridge.cfg_read(r)) for r in (0x10, 0x14, 0x18, 0x1c, 0x20)], ["0xc", "0x8", "0x10000000", "0x10008008", "0x1"])
        self.assertEqual(self.bridge.cfg_read(4, 2) & 7, 2)
        self.bridge.master(True)
        self.assertEqual(self.bridge.cfg_read(4, 2) & 7, 6)
        self.bridge.master(False)
        self.assertEqual(self.bridge.cfg_read(4, 2) & 7, 2)
        self.assertEqual([(b.address, b.size) for b in self.bridge.map()], [(b.address, b.size) for b in self.bars])

    def test_bars_that_do_not_fit(self):
        for flags, size in ((0, 1 << 32), (4, 1 << 32), (8, 1 << 32), (12, 1 << 36)):
            bars = (Bar*6)()
            bars[0].size, bars[0].flags = size, flags
            self.assertEqual(self.lib.xb_pcie_assign(self.b, self.bridge.bus, bars, 0x10000000, 0x800000000), -errno.ERANGE)
            self.assertEqual(self.bridge.cfg_read(4, 2) & 7, 0)
        bars[0].size = 1 << 35
        check(self.lib.xb_pcie_assign(self.b, self.bridge.bus, bars, 0x10000000, 0x800000000))

    def test_single_tlp_byte_enables(self):
        address = self.bars[3].address
        self.bridge.write(address, b"abcd")
        v = U32(0x1234)
        check(self.lib.xb_tlp(self.b, 0x60, address+1, C.byref(v), 2))
        self.assertEqual(self.bridge.read(address, 4), b"a\x34\x12d")
        check(self.lib.xb_tlp(self.b, 0x20, address+1, C.byref(v), 2))
        self.assertEqual(v.value, 0x1234)
        self.assertEqual(self.lib.xb_tlp(self.b, 0x20, address+3, C.byref(v), 2), -errno.EINVAL)

    def test_stream_both_directions_and_64bit_address(self):
        payload = bytes(range(256))*4097
        self.bridge.write(self.model.DRAM, payload)
        self.assertEqual(self.bridge.read(self.model.DRAM, len(payload)), payload)
        self.assertTrue(any(row[0] == "bulk" and row[2] == 0x40000 for row in self.model.log))

    def test_failed_stream_is_not_left_armed(self):
        address, m = self.bars[3].address, self.model
        m.short_bulk_next = True
        self.assertEqual(self.lib.xb_mem_write(self.b, address, bytes(4096), 4096), -errno.EIO)
        self.assertIsNone(m.stream)
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, bytes(512), 512), -errno.EIO)
        self.assertEqual(self.lib.xb_mem_write(self.b, address, bytes(4), 4), -errno.EIO)
        self.assertEqual(self.lib.xb_mem_read(self.b, address, C.create_string_buffer(4), 4), -errno.EIO)
        self.bridge.write32(address, 5)
        self.assertEqual(self.bridge.read32(address), 5)
        self.assertFalse(m.errors)

    def test_after_slot_power_only_streams(self):
        check(self.lib.xb_pcie_power(self.b, 1, 1))
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, bytes(512), 512), -errno.EIO)
        bars = self.bridge.setup()
        self.bridge.write(bars[3].address, b"abcd")
        self.assertEqual(self.bridge.read(bars[3].address, 4), b"abcd")

    def test_usb2_and_usb3_xdata_limits_and_banks(self):
        for usb2, cap in ((False, 512), (True, 64)):
            m = Handmade(usb2=usb2)
            with Bridge(self.lib, emulator=m) as b:
                payload = bytes(range(256))*5
                m.xdata[1][0x100:0x600] = payload
                out = C.create_string_buffer(len(payload))
                check(self.lib.xb_xdata_read(b.handle, 1, 0x100, out, len(payload)))
                self.assertEqual(out.raw, payload)
                self.assertTrue(all(r[-1] <= cap for r in m.log))
                check(self.lib.xb_xdata_write(b.handle, 1, 0x400, b"xyz", 3))
                self.assertEqual(m.xdata[1][0x400:0x403], b"xyz")
                self.assertTrue(all(r[-1] == 0 for r in m.log if r[2] == 0xe5))

    def test_completion_status_timeout_short_transfer(self):
        self.model.completion_status = 1
        self.assertEqual(self.lib.xb_cfg_read(self.b, self.bridge.bus, 0, 0, 0, 4, C.byref(U32())), -errno.EPROTO)
        self.model.completion_status = 0
        self.model.firmware_status = 255
        self.assertEqual(self.lib.xb_cfg_read(self.b, self.bridge.bus, 0, 0, 0, 4, C.byref(U32())), -errno.ETIMEDOUT)
        self.model.firmware_status = 0
        self.model.short_next = True
        self.assertEqual(self.lib.xb_xdata_read(self.b, 0, 0, C.create_string_buffer(4), 4), -errno.EIO)
        self.model.timeout_next = True
        self.assertEqual(self.lib.xb_xdata_read(self.b, 0, 0, C.create_string_buffer(4), 4), -errno.ETIMEDOUT)

    def test_power_requires_explicit_policy(self):
        n = len(self.model.log)
        self.assertEqual(self.lib.xb_pcie_power(self.b, 1, 0), -errno.EPERM)
        self.assertEqual(len(self.model.log), n)

    def test_capabilities_and_cycle_detection(self):
        off = C.c_uint()
        check(self.lib.xb_pcie_capability(self.b, self.bridge.bus, 5, 0, C.byref(off)))
        self.assertEqual(off.value, 0x50)
        check(self.lib.xb_pcie_capability(self.b, self.bridge.bus, 11, 1, C.byref(off)))
        self.assertEqual(off.value, 0x100)
        self.model.config[self.model.ENDPOINT_BUS][0x51] = 0x50
        self.assertEqual(self.lib.xb_pcie_capability(self.b, self.bridge.bus, 9, 0, C.byref(off)), -errno.EPROTO)

    def test_reject_misalignment_and_overflow_before_io(self):
        n = len(self.model.log)
        self.assertEqual(self.lib.xb_mem_read(self.b, 1, None, 4), -errno.EINVAL)
        self.assertEqual(self.lib.xb_mem_write(self.b, 0xfffffffffffffffC, b"12345678", 8), -errno.EINVAL)
        self.assertEqual(self.lib.xb_xdata_read(self.b, 0, 65535, b"1234", 4), -errno.EINVAL)
        self.assertEqual(len(self.model.log), n)

    def test_xdata_alias_write_and_boundary_crossing(self):
        check(self.lib.xb_xdata_write(self.b, 0, 0xa800, b"ABCD", 4))
        self.assertEqual(self.model.sys[0x800:0x804], b"ABCD")
        self.model.sys[-1] = 0x55
        self.model.xdata[0][0xb000] = 0xaa
        result = C.create_string_buffer(2)
        check(self.lib.xb_xdata_read(self.b, 0, 0xafff, result, 2))
        self.assertEqual(result.raw, b"\x55\xaa")


class TransportInTheSlot(InTheSlot, TransportTests):
    pass


class Dock(Handmade):
    """Records configuration writes; `missing` is a bus where nothing answers."""
    missing = None

    def cfg(self, address, write=None, be=15):
        if address >> 24 == self.missing:
            raise ProtocolError("unsupported request")
        if write is not None:
            self.__dict__.setdefault("writes", []).append((address >> 24, address & 4095))
        return super().cfg(address, write, be)


class FindTests(unittest.TestCase):
    def setUp(self):
        self.lib = library()

    def connect(self, model):
        bridge = Bridge(self.lib, emulator=model)
        self.addCleanup(bridge.close)
        return bridge

    def numbers(self, model):
        return [int.from_bytes(model.config[i][0x19:0x1b], "little") for i in range(model.ENDPOINT_BUS)]

    def test_new_dock_then_the_same_dock_again(self):
        for bus in (1, 2, 3, 4):
            model = Dock(endpoint_bus=bus)
            endpoint = bytes(model.config[bus])
            self.assertEqual(self.connect(model).find(), bus)
            routed = [bytes(c) for c in model.config]
            self.assertEqual(self.numbers(model), [bus << 8 | i+1 for i in range(bus)])
            self.assertEqual(routed[bus], endpoint)
            # A second program reads its way down, then writes the same route once more.
            model.writes.clear()
            self.assertEqual(self.connect(model).find(), bus)
            self.assertEqual([bytes(c) for c in model.config], routed)
            self.assertEqual(len(model.writes), 6*bus)
            self.assertFalse(model.errors)

    def test_numbers_left_by_others(self):
        for left in ([0xff0100, 0xff0201], [0x010100, 0], [0x020100, 0x050500], [0x040200, 0x040200]):
            model = Dock(endpoint_bus=2)
            for config, value in zip(model.config, left):
                config[0x18:0x1c] = value.to_bytes(4, "little")
            self.assertEqual(self.connect(model).find(), 2)
            self.assertEqual(self.numbers(model), [0x201, 0x202])
            self.assertFalse(model.errors)

    def test_config_access_finds_the_device(self):
        bridge = self.connect(Dock(endpoint_bus=2))
        self.assertEqual(bridge.cfg_read(0), 0x00011234)
        self.assertEqual(bridge.bus, 2)

    def test_no_device(self):
        for bus in (0, 1, 2):
            model = Dock(endpoint_bus=2)
            model.missing = bus
            found = C.c_uint(99)
            self.assertEqual(self.lib.xb_pcie_find(self.connect(model).handle, C.byref(found)), -errno.ENODEV)
            self.assertEqual(found.value, 99)
            self.assertFalse(any(reg == 0x20 for _, reg in model.writes) if bus else hasattr(model, "writes"))
        for identity in (b"\xff"*4, bytes(4)):
            model = Dock(endpoint_bus=2)
            model.config[2][:4] = identity
            self.assertEqual(self.lib.xb_pcie_find(self.connect(model).handle, C.byref(found)), -errno.ENODEV)

    def test_a_device_that_is_still_starting(self):
        model = Dock(endpoint_bus=2)
        model.starting = 5
        bridge = self.connect(model)
        self.assertEqual(bridge.find(), 2)
        self.assertEqual(model.starting, 0)
        model.starting = 1
        self.assertEqual(self.lib.xb_cfg_read(bridge.handle, 2, 0, 0, 0, 4, C.byref(U32())), -errno.EAGAIN)
        self.assertFalse(model.errors)

    def test_too_many_bridges_and_errors(self):
        found = C.c_uint(99)
        model = Dock(endpoint_bus=4)
        model.config[4][0x0e] = 1
        self.assertEqual(self.lib.xb_pcie_find(self.connect(model).handle, C.byref(found)), -errno.ENODEV)
        model = Dock(endpoint_bus=2)
        model.firmware_status = 255
        self.assertEqual(self.lib.xb_pcie_find(self.connect(model).handle, C.byref(found)), -errno.ETIMEDOUT)
        self.assertEqual(found.value, 99)
        self.assertEqual(self.lib.xb_pcie_find(None, C.byref(found)), -errno.EINVAL)


if __name__ == "__main__":
    unittest.main()
