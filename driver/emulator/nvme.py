# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""A made-up NVMe controller on the model of the dock.  It knows one command, identify controller."""
import struct

from handmade import Handmade


class Nvme(Handmade):
    ENDPOINT_BUS = 2
    IDENTITY, CLASS = 0x00021234, 0x010802
    BAR_SIZES = (0x4000, 0, 0, 0, 0, 0)
    BAR_FLAGS = (4, 0, 0, 0, 0, 0)
    status = 0        # of the next completion
    silent = False    # never complete

    def _setup_endpoint(self, dram_size):
        super()._setup_endpoint(dram_size)
        # CAP: 2 entries, contiguous queues, ready within 0.5 s, NVM commands, 4 KiB pages
        struct.pack_into("<Q", self.bar_data[0], 0, 1 | 1 << 16 | 1 << 24 | 1 << 37)

    def endpoint_write(self, data, offset, value):
        if data is not self.bar_data[0]:
            return
        self.require(len(value) == 4, "registers take 4-byte writes here")
        word = int.from_bytes(value, "little")
        if offset == 0x14:
            if word & 1:
                self.require(word >> 16 & 15 == 6 and word >> 20 & 15 == 4, "queue entry sizes")
                self.head = 0
            struct.pack_into("<I", data, 0x1c, word & 1)
        elif offset == 0x1000:
            self.command(word)

    def command(self, tail):
        regs = self.bar_data[0]
        self.require(regs[0x1c] & 1, "doorbell while the controller is off")
        self.require_master()
        sizes, submission, completion = struct.unpack_from("<IQQ", regs, 0x24)
        self.require(tail == (self.head+1) % ((sizes & 0xfff)+1), "one command at a time")
        self.require(not (submission | completion) & 0xfff, "queues start on a page")
        entry = self.read_memory(submission+64*self.head, 64)
        operation, number = entry[0], int.from_bytes(entry[2:4], "little")
        self.require(operation == 6 and entry[40] == 1, "only identify controller")
        self.head = tail
        if self.silent:
            return
        if not self.status:
            answer = bytearray(4096)
            answer[4:24] = b"MODEL-0001".ljust(20)
            answer[24:64] = b"Modeled NVMe controller".ljust(40)
            answer[64:72] = b"1.0".ljust(8)
            answer[280:296] = (10**12).to_bytes(16, "little")
            answer[516:520] = (1).to_bytes(4, "little")
            self.write_memory(struct.unpack_from("<Q", entry, 24)[0], answer, device=True)
        self.write_memory(completion, struct.pack("<IIHHHH", 0, 0, tail, 0, number, self.status << 1 | 1), device=True)
