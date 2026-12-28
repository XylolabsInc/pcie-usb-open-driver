# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
import json
import os
import subprocess
import sys
import unittest
from test_transport import ROOT


class ToolTests(unittest.TestCase):
    def run_tool(self, tool, *args, env=None, status=0):
        result = subprocess.run([sys.executable, str(ROOT/"tools"/tool), *args], capture_output=True, text=True,
                                env=os.environ | (env or {}), timeout=20)
        self.assertEqual(result.returncode, status, result.stdout+result.stderr)
        return result

    def xbctl(self, *args):
        return json.loads(self.run_tool("xbctl", "--emulator", *args).stdout)

    def test_xbctl(self):
        self.assertEqual(self.xbctl("info")["ltssm"], "78")
        self.assertEqual(self.xbctl("up"), {"ltssm": "78"})
        self.assertTrue(self.xbctl("sram")["equal"])
        self.assertEqual(self.xbctl("latency", "3")["count"], 3)
        self.assertEqual(self.xbctl("poke", "3", "0x10", "0x12345678"), {})
        self.assertEqual(self.xbctl("peek", "0", "0x3ffffc"), {"value": "00000000"})
        for bus in (2, 4):
            record = self.xbctl("--emulator-bus", str(bus), "config")
            self.assertEqual((record["bus"], record["dwords"][0]), (bus, "00011234"))
        self.assertEqual([(x["index"], x["bytes"]) for x in self.xbctl("bars")["bars"]], [(0, 0x400000), (2, 0x2000), (3, 0x8000), (4, 64)])

    def test_xbctl_refuses(self):
        self.run_tool("xbctl", "info", status=2)
        self.run_tool("xbctl", "--emulator", "-d", "1:2", "info", status=2)
        for args in (("4", "0"), ("1", "0"), ("6", "0"), ("2", "2"), ("2", "0x2000"), ("2", "-4")):
            self.run_tool("xbctl", "--emulator", "peek", *args, status=1)


if __name__ == "__main__":
    unittest.main()
