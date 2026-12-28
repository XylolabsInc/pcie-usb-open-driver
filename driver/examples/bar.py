#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Map the BARs of the device and dump a part of one of them.

Reading a register can have side effects, and some addresses never answer: start where the documentation of your device
says it is safe."""
from common import connect, hexdump, parser
from handmade import Handmade


def main():
    p = parser(__doc__)
    p.add_argument("bar", type=int, choices=range(6))
    p.add_argument("offset", type=lambda s: int(s, 0), nargs="?", default=0)
    p.add_argument("size", type=lambda s: int(s, 0), nargs="?", default=64)
    args = p.parse_args()
    with connect(args, Handmade) as b:
        bar = b.map()[args.bar]
        if not bar.size or bar.flags & 1:
            p.error(f"BAR{args.bar} is not a memory BAR")
        if args.offset % 4 or args.size % 4 or args.offset < 0 or args.size <= 0 or args.offset+args.size > bar.size:
            p.error(f"offset and size are multiples of 4 inside the {bar.size} bytes of BAR{args.bar}")
        # Single reads have a time limit in the dock.  b.read() streams and is faster, for memory that is known to answer.
        hexdump(b"".join(b.read32(bar.address+i).to_bytes(4, "little") for i in range(args.offset, args.offset+args.size, 4)), args.offset)


if __name__ == "__main__":
    main()
