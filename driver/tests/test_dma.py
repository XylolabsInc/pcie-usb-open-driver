# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
import ctypes as C
import errno
import random
import struct
import time
from test_transport import InTheSlot, ROOT
from xbridge import Bridge, DmaConfig, check, library
from handmade import Handmade, ProtocolError
import unittest


def configure(bridge, bars, trigger=0, channel=0):
    c = DmaConfig(bars[2].address, bars[2].size, bars[0].address, Handmade.LISTS, bars[0].size, Handmade.LISTS+0x3ff000, trigger, channel)
    bridge.master(True)
    check(bridge.lib.xb_dma_configure(bridge.handle, C.byref(c)))
    return c


class DmaTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lib = library()

    def setUp(self):
        self.model = Handmade()
        self.bridge = Bridge(self.lib, emulator=self.model)
        self.b = self.bridge.handle
        self.bars = self.bridge.setup()
        self.config = configure(self.bridge, self.bars)

    def tearDown(self):
        self.bridge.close()

    def copy(self, direction, address, data):
        return self.lib.xb_dma_copy(self.b, direction, address, data, len(data))

    def test_loopback_boundaries_preserve_device_and_host_guards(self):
        payload = 0x40000-512
        for n in (1, 3, 511, 512, 513, 16383, 16384, 16385, payload-1, payload, payload+1, 0x40000, 0x40001, 1048579):
            with self.subTest(n=n):
                source = (bytes(range(256))*(n//256+1))[:n]
                host = C.create_string_buffer(source, n)
                destination = self.model.DRAM+37
                self.model.dram[:n+128] = b"G"*(n+128)
                check(self.copy(0, destination, host))
                self.assertEqual(self.model.read_memory(destination, n), source)
                self.assertEqual(self.model.dram[36], ord("G"))
                self.assertEqual(self.model.dram[n+37], ord("G"))
                guarded = C.create_string_buffer(b"H"*(n+32), n+32)
                check(self.lib.xb_dma_copy(self.b, 1, destination, C.byref(guarded, 16), n))
                self.assertEqual(guarded.raw, b"H"*16+source+b"H"*16)
        self.assertFalse(self.model.errors)

    def test_64_mib_loopback(self):
        n = 64*1024*1024
        m = Handmade(dram_size=n+4096)
        with Bridge(self.lib, emulator=m) as b:
            configure(b, b.setup())
            source = bytes(range(256))*(n//256)
            data = C.create_string_buffer(source, n)
            check(self.lib.xb_dma_copy(b.handle, 0, m.DRAM, data, n))
            C.memset(data, 0, n)
            check(self.lib.xb_dma_copy(b.handle, 1, m.DRAM, data, n))
            self.assertEqual(data.raw, source)
            self.assertFalse(m.errors)

    def test_double_buffer_fill_overlaps_active_read(self):
        data = C.create_string_buffer(0x90000)
        start = len(self.model.log)
        check(self.copy(0, self.model.DRAM, data))
        rows = self.model.log[start:]
        begin = next(i for i, row in enumerate(rows) if row[0] == "dma_start")
        done = next(i for i, row in enumerate(rows) if row[0] == "dma_done")
        fill = next(i for i, row in enumerate(rows[begin+1:], begin+1) if row[0] == "control" and row[2] == 0xf2)
        self.assertLess(begin, fill)
        self.assertLess(fill, done)
        f2 = [r for r in rows if r[0] == "control" and r[2] == 0xf2]
        self.assertEqual([r[4] & 255 for r in f2], [0, 16, 0])

    def test_d2h_arm_submit_payload_trigger_order(self):
        data = C.create_string_buffer(1024)
        start = len(self.model.log)
        check(self.copy(1, self.model.DRAM, data))
        rows = self.model.log[start:]
        arm = next(i for i, row in enumerate(rows) if row[0] == "control" and row[2] == 0xf2)
        submit = next(i for i, row in enumerate(rows) if row[0] == "submit")
        start = next(i for i, row in enumerate(rows) if row[0] == "dma_start")
        trigger = next(i for i, row in enumerate(rows) if row[0] == "trigger")
        self.assertLess(arm, submit)
        self.assertLess(submit, start)
        self.assertLess(start, trigger)
        self.assertFalse(self.model.pending)

    def test_switchable_trigger_rules_and_channels(self):
        for trigger, name in ((0, "dword"), (1, "phase")):
            for channel in range(4):
                m = Handmade(trigger=name, usb2=bool(channel % 2))
                with Bridge(self.lib, emulator=m) as b:
                    configure(b, b.setup(), trigger, channel)
                    data = C.create_string_buffer(b"Q"*513, 513)
                    check(self.lib.xb_dma_copy(b.handle, 0, m.DRAM, data, 513))
                    C.memset(data, 0, 513)
                    check(self.lib.xb_dma_copy(b.handle, 1, m.DRAM, data, 513))
                    self.assertEqual(data.raw, b"Q"*513)
                    self.assertFalse(m.errors)

    def test_wrong_trigger_fails_instead_of_succeeding(self):
        self.model.trigger = "phase"
        self.assertEqual(self.copy(1, self.model.DRAM, C.create_string_buffer(512)), -errno.ETIMEDOUT)
        self.assertIn("trigger does not match selected rule", self.model.errors)
        self.assertEqual(self.copy(0, self.model.DRAM, C.create_string_buffer(512)), -errno.EIO)

    def test_fence_value_and_timeout(self):
        self.model.write_memory(0x820800, struct.pack("<I", 0x12345678), device=True)
        check(self.lib.xb_fence_wait(self.b, 0x12345678, 10))
        self.assertEqual(self.lib.xb_fence_wait(self.b, 0x78, 3), -errno.ETIMEDOUT)
        self.assertTrue(any(r[2] == 0xe4 and r[3] == 0xa800 for r in self.model.log if r[0] == "control"))

    def test_signal_collision_and_trigger_before_payload_rejected(self):
        self.model.f2 = dict(incoming=True, offset=0, size=512, trigger=False, written=0)
        with self.assertRaisesRegex(ProtocolError, "collides"):
            self.model.write_memory(0x820800, bytes(4), device=True)
        with self.assertRaisesRegex(ProtocolError, "before payload"):
            self.model.write_memory(0x82200c, bytes(4), device=True)

    def test_dma_timeout_poison_and_stopped_residual(self):
        for stopped in (False, True):
            m = Handmade()
            with Bridge(self.lib, emulator=m) as b:
                configure(b, b.setup())
                check(self.lib.xb_set_timeout(b.handle, 4))
                m.stall_dma, m.stopped_with_residual = not stopped, stopped
                start = time.monotonic()
                rc = self.lib.xb_dma_copy(b.handle, 0, m.DRAM, C.create_string_buffer(1024), 1024)
                self.assertEqual(rc, -errno.ETIMEDOUT)
                self.assertLess(time.monotonic()-start, 0.2)
                self.assertEqual(self.lib.xb_dma_copy(b.handle, 0, m.DRAM, C.create_string_buffer(4), 4), -errno.EIO)
                self.assertTrue(any(r[0] == "dma_stop" for r in m.log))

    def test_abort_link_down_and_cancel_after_submit(self):
        for fault, expected in (("abort_dma", -errno.EIO), ("link_down", -errno.ENODEV)):
            m = Handmade()
            with Bridge(self.lib, emulator=m) as b:
                configure(b, b.setup())
                setattr(m, fault, True)
                self.assertEqual(self.lib.xb_dma_copy(b.handle, 0, m.DRAM, C.create_string_buffer(4), 4), expected)
        self.model.fail_doorbell = True
        self.assertEqual(self.copy(1, self.model.DRAM, C.create_string_buffer(512)), -errno.EIO)
        self.assertFalse(self.model.pending)
        self.assertIn(("cancel",), self.model.log)

    def test_bulk_read_in_two_halves_and_after_a_failure(self):
        m, out, cookie = self.model, C.create_string_buffer(512), C.c_void_p()
        start, finish = self.lib.xb_sram_read_start, self.lib.xb_sram_read_finish
        for offset in (1, 0x80000):
            self.assertEqual(start(self.b, offset, out, 512, C.byref(cookie)), -errno.EINVAL)
        check(start(self.b, 0x40000, out, 512, C.byref(cookie)))
        m.write_memory(0x240000, bytes(range(256)) * 2, device=True)
        m.write_memory(0x82200c, bytes(4), device=True)
        check(finish(self.b, cookie, 512))
        self.assertEqual(out.raw, bytes(range(256)) * 2)
        # No trigger: the read times out, and the session takes no other transfer.
        check(self.lib.xb_set_timeout(self.b, 5))
        check(start(self.b, 0, out, 512, C.byref(cookie)))
        self.assertEqual(finish(self.b, cookie, 512), -errno.ETIMEDOUT)
        self.assertFalse(m.pending)
        self.assertEqual(start(self.b, 0, out, 512, C.byref(cookie)), -errno.EIO)
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, out, 512), -errno.EIO)
        self.assertEqual(self.copy(0, m.DRAM, out), -errno.EIO)
        self.bridge.read32(self.bars[0].address)

    def test_failed_write_ends_the_bulk_transfers(self):
        data = C.create_string_buffer(512)
        self.model.short_bulk_next = True
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, data, 512), -errno.EIO)
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, data, 512), -errno.EIO)

    def test_no_bus_mastering_no_copy(self):
        self.bridge.master(False)
        self.assertEqual(self.copy(0, self.model.DRAM, C.create_string_buffer(512)), -errno.EIO)
        self.assertEqual(self.model.errors, ["bus mastering is off"])

    def test_list_window(self):
        def rc(**change):
            c = DmaConfig(*(getattr(self.config, n) for n, _ in DmaConfig._fields_))
            for name, value in change.items():
                setattr(c, name, value)
            return self.lib.xb_dma_configure(self.b, C.byref(c))
        lists = self.model.LISTS
        self.assertEqual(rc(lists_bytes=0x1000, scratch_device=lists+0xe00), 0)
        for change in (dict(lists_bytes=512), dict(lists_bytes=0x1000, scratch_device=lists+0xe10), dict(scratch_device=lists+64)):
            self.assertEqual(rc(**change), -errno.EINVAL)

    def test_invalid_ranges(self):
        n = len(self.model.log)
        self.assertEqual(self.copy(0, self.config.scratch_device, C.create_string_buffer(512)), -errno.EINVAL)
        self.assertEqual(self.lib.xb_sram_write(self.b, 1, b"a"*512, 512), -errno.EINVAL)
        self.assertEqual(self.lib.xb_sram_write(self.b, 0, b"a"*513, 513), -errno.EINVAL)
        self.assertEqual(len(self.model.log), n)

    def test_short_bulk_never_publishes_output_or_starts_input_dma(self):
        self.model.short_in_next = True
        data = C.create_string_buffer(b"G"*513, 513)
        self.assertEqual(self.copy(1, self.model.DRAM, data), -errno.EIO)
        self.assertEqual(data.raw, b"G"*513)
        m = Handmade()
        with Bridge(self.lib, emulator=m) as b:
            configure(b, b.setup())
            m.short_bulk_next = True
            before = len(m.log)
            self.assertEqual(self.lib.xb_dma_copy(b.handle, 0, m.DRAM, data, 513), -errno.EIO)
            self.assertFalse(any(r[0] == "dma_start" for r in m.log[before:]))


class DmaInTheSlot(InTheSlot, DmaTests):
    pass


if __name__ == "__main__":
    unittest.main()
