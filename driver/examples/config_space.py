#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Show what is on the PCIe bus: every bridge on the way and the device, its link, capabilities, BARs and config space."""
from common import connect, hexdump, parser
from handmade import Handmade

CAPABILITIES = {1: "power management", 5: "MSI", 9: "vendor-specific", 0x10: "PCI Express", 0x11: "MSI-X"}


def capabilities(b, bus):
    """(id, offset) of every capability in the first 256 bytes"""
    if not b.cfg_read(6, 2, bus) & 0x10:
        return
    at, seen = b.cfg_read(0x34, 1, bus) & 0xfc, set()
    while at and at not in seen:
        seen.add(at)
        head = b.cfg_read(at, 4, bus)
        yield head & 0xff, at
        at = head >> 8 & 0xfc


def main():
    args = parser(__doc__).parse_args()
    with connect(args, Handmade) as b:
        last = b.find()
        for bus in range(last+1):
            ids, kind = b.cfg_read(0, 4, bus), b.cfg_read(8, 4, bus)
            print(f"bus {bus}: {ids & 0xffff:04x}:{ids >> 16:04x} class {kind >> 8:06x} revision {kind & 0xff:02x}"
                  + (" bridge" if bus < last else ""))
        for kind, at in capabilities(b, last):
            print(f"  capability {at:02x}: {CAPABILITIES.get(kind, hex(kind))}")
            if kind == 0x10:
                link = b.cfg_read(at+0x12, 2)
                print(f"    link Gen{link & 15} x{link >> 4 & 63}")
        for bar in b.bars():
            if bar.size:
                what = "I/O" if bar.flags & 1 else f"{64 if bar.flags & 4 else 32}-bit" + (" prefetchable" if bar.flags & 8 else "")
                print(f"  BAR{bar.index}: {bar.size} bytes, {what}")
        hexdump(b"".join(b.cfg_read(i).to_bytes(4, "little") for i in range(0, 256, 4)))


if __name__ == "__main__":
    main()
