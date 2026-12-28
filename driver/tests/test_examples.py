# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
import subprocess
import sys
import unittest
from test_transport import ROOT

sys.path.insert(0, str(ROOT/"examples"))
from nvme import Nvme
from nvme_identify import identify
from xbridge import Bridge, library


class ExampleTests(unittest.TestCase):
    def run_example(self, name, *args, status=0):
        r = subprocess.run([sys.executable, str(ROOT/"examples"/name), "--emulator", *args], capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, status, r.stdout+r.stderr)
        return r.stdout+r.stderr

    def test_config_space(self):
        out = self.run_example("config_space.py")
        for line in ("bus 0: 1b21:2464", "bus 4: 1234:0001 class 120000 revision 01", "capability 50: MSI",
                     "BAR0: 4194304 bytes, 64-bit prefetchable", "BAR3: 32768 bytes, 32-bit prefetchable", "BAR4: 64 bytes, I/O"):
            self.assertIn(line, out)

    def test_bar(self):
        self.assertEqual(len(self.run_example("bar.py", "2", "0x200", "32").splitlines()), 2)
        self.assertIn("not a memory BAR", self.run_example("bar.py", "4", status=2))
        self.assertIn("multiples of 4", self.run_example("bar.py", "2", "0x1ffc", "8", status=2))

    def test_nvme_identify(self):
        out = self.run_example("nvme_identify.py")
        self.assertIn("Modeled NVMe controller", out)
        self.assertIn("1000000000000 bytes", out)


class NvmeTests(unittest.TestCase):
    def setUp(self):
        self.model = Nvme()
        self.bridge = Bridge(library(), emulator=self.model)
        self.addCleanup(self.bridge.close)

    def off(self):
        """The controller is off and cannot write any more."""
        self.assertEqual(self.model.bar_data[0][0x1c], 0)
        self.assertEqual(self.bridge.cfg_read(4, 2) & 6, 2)

    def test_twice(self):
        first = identify(self.bridge)
        self.assertEqual(first[4:14], b"MODEL-0001")
        self.off()
        self.assertEqual(identify(self.bridge), first)
        self.assertFalse(self.model.errors)

    def test_error_status_and_other_devices(self):
        self.model.status = 0x0b
        with self.assertRaisesRegex(RuntimeError, "status 000b"):
            identify(self.bridge)
        self.off()
        self.model.config[2][9:12] = b"\0\0\3"
        with self.assertRaisesRegex(RuntimeError, "class 030000"):
            identify(self.bridge)


if __name__ == "__main__":
    unittest.main()
