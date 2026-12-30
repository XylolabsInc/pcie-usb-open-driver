# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Input validation tests for the Python ctypes binding."""
import ctypes as C
import errno
import unittest

import xbridge


class _StubEmulator:
    def __init__(self):
        self.usb2 = 0
        self.calls = 0

        def control(_user, kind, request, _value, _index, data, size, _timeout):
            self.calls += 1
            if kind == 0xc0 and request == 0xe4:
                if size:
                    C.memset(data, 0x5a, size)
                return size
            return -errno.EPIPE

        def bulk(_user, _endpoint, _data, _size, actual, _timeout):
            self.calls += 1
            actual[0] = 0
            return -errno.ENODEV

        def submit(_user, _endpoint, _data, _size, _cookie, _timeout):
            self.calls += 1
            return -errno.ENODEV

        def finish(_user, _cookie, _actual, _timeout):
            self.calls += 1
            return -errno.ENODEV

        def cancel(_user, _cookie):
            pass

        def close(_user):
            pass

        self._callbacks = (
            xbridge.CONTROL(control),
            xbridge.BULK(bulk),
            xbridge.SUBMIT(submit),
            xbridge.FINISH(finish),
            xbridge.CANCEL(cancel),
            xbridge.CLOSE(close),
        )
        self.transport = xbridge.Transport(*self._callbacks)


class BridgeValidationTests(unittest.TestCase):
    def setUp(self):
        self.lib = xbridge.library()
        self.emu = _StubEmulator()
        self.bridge = xbridge.Bridge(self.lib, emulator=self.emu)

    def tearDown(self):
        self.bridge.close()

    def test_device_string_rejects_truncation(self):
        for bad in ("4294967298:3", "-1:3", "1:4294967296", "1:-1"):
            with self.assertRaises(ValueError, msg=bad):
                xbridge.Bridge(self.lib, device=bad)

    def test_xdata_bounds_and_zero(self):
        self.assertEqual(self.bridge.xdata_read(0xffff, 0), b"")
        self.assertEqual(self.bridge.xdata_read(0x1000, 4), b"\x5a" * 4)
        self.bridge.xdata_write(0xffff, b"")
        for bad in (-1, 0x10000, 1 << 32, True):
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.xdata_read(bad, 4)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.xdata_write(bad, b"\x00")
        with self.assertRaises(ValueError):
            self.bridge.xdata_read(0, -1)
        with self.assertRaises(ValueError):
            self.bridge.xdata_read(0, 1 << (C.sizeof(xbridge.SZ) * 8))
        calls = self.emu.calls
        with self.assertRaises(OSError) as cm:
            self.bridge.xdata_read(0xfff0, 1 << 30)
        self.assertEqual(cm.exception.errno, errno.EINVAL)
        self.assertEqual(self.emu.calls, calls)

    def test_stream_read_write_bounds_and_zero(self):
        self.assertEqual(self.bridge.read(0, 0), b"")
        self.assertEqual(self.bridge.read((1 << 64) - 4, 0), b"")
        self.bridge.write(0, b"")
        for bad in (-1, 1 << 64, True):
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.read(bad, 4)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.write(bad, b"\x00\x00\x00\x00")
        with self.assertRaises(ValueError):
            self.bridge.read(0, -1)
        max_aligned = (1 << (C.sizeof(xbridge.SZ) * 8)) - 4
        calls = self.emu.calls
        for addr, size in (((1 << 64) - 4, 4), ((1 << 64) - 4, 1 << 30), (1, 1 << 30), (0, max_aligned)):
            with self.assertRaises(OSError) as cm:
                self.bridge.read(addr, size)
            self.assertEqual(cm.exception.errno, errno.EINVAL)
        self.assertEqual(self.emu.calls, calls)

    def test_cfg_tlp_and_sram_reject_truncation(self):
        for bad in (-1, 1 << 32, True):
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.sram_write(bad, bytes(512))
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.cfg_read(bad, 4, bus=0)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.cfg_read(0, bad, bus=0)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.cfg_read(0, 4, bus=bad)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.cfg_write(bad, 0, 4, bus=0)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.cfg_write(0, bad, 4, bus=0)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.write32(0, bad)
        for bad in (-1, 1 << 64, True):
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.read32(bad)
            with self.assertRaises(ValueError, msg=bad):
                self.bridge.write32(bad, 0)


if __name__ == "__main__":
    unittest.main()
