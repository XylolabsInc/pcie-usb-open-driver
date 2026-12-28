# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Arguments and connection for the examples: a dock, or the software model."""
import argparse
from pathlib import Path
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT/"python"), str(ROOT/"emulator")]
from xbridge import Bridge


def parser(text):
    p = argparse.ArgumentParser(description=text, formatter_class=argparse.RawDescriptionHelpFormatter)
    where = p.add_mutually_exclusive_group(required=True)
    where.add_argument("-d", "--device", metavar="BUS:ADDRESS", help="a dock from \"xbctl list\"")
    where.add_argument("--emulator", action="store_true", help="the software model")
    return p


def connect(args, model):
    return Bridge(emulator=model()) if args.emulator else Bridge(device=args.device)


def hexdump(data, start=0):
    for i in range(0, len(data), 16):
        row = data[i:i+16]
        print(f"{start+i:06x}  {row.hex(' '):47}  {''.join(chr(c) if 32 <= c < 127 else '.' for c in row)}")
