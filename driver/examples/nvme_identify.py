#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Ask an NVMe controller for its identify data, with its queues and the answer in the memory of the dock.

Resets the controller and turns it off again at the end.  Identify is the only command it gets; nothing is read from or
written to the disk.  It has run on the software model only."""
import time

from common import connect, parser
from nvme import Nvme
from xbridge import SRAM, SYS

# What the controller sees, and how the host gets at the same place:
ANSWER = SRAM               # 4 KiB, host reads it at XDATA 0xF000
QUEUE = SRAM+0x4000         # submission queue, host writes it with a bulk transfer
DONE, DONE_X = SYS, 0xa000  # completion queue, host polls it by control reads
CAP, CC, CSTS, AQA, ASQ, ACQ, BELL = 0, 0x14, 0x1c, 0x24, 0x28, 0x30, 0x1000


def wait(what, seconds, ready):
    end = time.monotonic()+seconds
    while not ready():
        if time.monotonic() > end:
            raise TimeoutError(what)
        time.sleep(0.001)


def identify(b):
    if b.find() and b.cfg_read(8) >> 8 != 0x010802:
        raise RuntimeError(f"class {b.cfg_read(8) >> 8:06x} is not an NVMe controller")
    regs = b.setup()[0].address
    if b.read32(regs+CAP+4) >> 16 & 15:
        raise RuntimeError("the controller does not take 4 KiB pages")
    limit = (b.read32(regs+CAP) >> 24)*0.5+1

    def enable(value):
        b.write32(regs+CC, value)

        def ready():
            state = b.read32(regs+CSTS)
            if state & 2 and value & 1:
                raise RuntimeError("the controller reports a fatal error")
            return state & 1 == value & 1
        wait("controller does not change its state", limit, ready)

    enable(0)
    try:
        b.sram_write(0, bytes(4096))
        command = bytearray(512)
        command[0:4] = (6 | 1 << 16).to_bytes(4, "little")  # identify, command 1
        command[24:32] = ANSWER.to_bytes(8, "little")
        command[40] = 1                                     # the controller itself
        b.sram_write(QUEUE-SRAM, command)
        b.xdata_write(DONE_X, bytes(32))
        b.write32(regs+AQA, 1 << 16 | 1)                    # two entries each
        for register, address in ((ASQ, QUEUE), (ACQ, DONE)):
            b.write32(regs+register, address)
            b.write32(regs+register+4, 0)
        b.master(True)
        enable(4 << 20 | 6 << 16 | 1)
        b.write32(regs+BELL, 1)
        entry = bytearray(16)

        def done():
            entry[:] = b.xdata_read(DONE_X, 16)
            return entry[14] & 1
        wait("no completion", 5, done)
        status = int.from_bytes(entry[14:16], "little") >> 1
        if status:
            raise RuntimeError(f"identify failed with status {status:04x}")
        return b.xdata_read(0xf000, 4096)
    finally:
        try:
            enable(0)
        finally:
            b.master(False)


def main():
    args = parser(__doc__).parse_args()
    with connect(args, Nvme) as b:
        data = identify(b)
    text = lambda a, z: data[a:z].decode("ascii", "replace").strip()
    print(f"model     {text(24, 64)}\nserial    {text(4, 24)}\nfirmware  {text(64, 72)}")
    capacity = int.from_bytes(data[280:296], "little")
    print(f"capacity  {f'{capacity} bytes' if capacity else 'not reported'}\nnamespaces {int.from_bytes(data[516:520], 'little')}")


if __name__ == "__main__":
    main()
