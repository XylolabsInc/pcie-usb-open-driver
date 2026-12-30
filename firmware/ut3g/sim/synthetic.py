#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""synthetic.py OUT: a made-up 256 KiB flash with valid lengths and checksums.

It holds no vendor code and stands in for a backup in the simulation and the tests.  Never write it to a dock."""
import hashlib,os,sys
sys.path.insert(0,os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import image
LENGTH=90000                                     # of the made-up vendor image
def flash():
  body=b''.join(hashlib.sha256(i.to_bytes(4,'little')).digest() for i in range(LENGTH//32+1))[:LENGTH]   # no two pages alike
  pages=b''
  for i,mark in enumerate((0x5A,0xA5)):
    p=bytearray([i+1]*8+[0xFF]*120); p[126]=mark; p[127]=sum(p[4:127])&255; pages+=p
  f=(pages+image.wrap(body)).ljust(image.SIZE,b'\xff'); image.parts(f); return f
if __name__=='__main__': open(sys.argv[1],'wb').write(flash())
