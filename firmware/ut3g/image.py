#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""What is in a UT3G flash backup, and what the firmware has to know about it.

  image.py BACKUP_256K            check the backup, print its parts and the constants of the rescue copy

Layout of the 256 KiB flash: two config pages of 128 bytes, the vendor image from 0x100 (length, body, 0xA5, sum, CRC32),
the rest of the first 128 KiB erased.  The second 128 KiB are erased on a new dock."""
import hashlib,sys,zlib
SIZE,REGION,IMG=0x40000,0x20000,0x100
PROVEN=0x1F000                                   # the firmware keeps its "proven" mark here; no image may reach it
class Bad(Exception): pass
def wrap(body): return len(body).to_bytes(4,'little')+body+bytes([0xA5,sum(body)&255])+zlib.crc32(body).to_bytes(4,'little')
def unwrap(b,what='image'):
  """the body of a wrapped image; its checksums have to be right"""
  n=int.from_bytes(b[:4],'little')
  if not 0x100<=n<=len(b)-10 or wrap(b[4:4+n])!=b[:n+10]: raise Bad(what+': length, 0xA5, sum or CRC32 wrong')
  return b[4:4+n]
def parts(flash):
  if len(flash)!=SIZE: raise Bad('backup is %d bytes, not 256 KiB'%len(flash))
  for i in(0,1):
    c=flash[128*i:128*i+128]
    if c[126]!=(0x5A,0xA5)[i] or c[127]!=sum(c[4:127])&255: raise Bad('config page %d: mark or sum wrong'%i)
  body=unwrap(flash[IMG:REGION],'vendor image'); end=IMG+len(body)+10
  if end>PROVEN: raise Bad('vendor image reaches 0x%X; the firmware needs 0x1F000 free'%end)
  if (4+len(body))%128>122: raise Bad('the trailer of this vendor image crosses a flash page; the rescue code cannot check that')
  if flash[end:REGION].strip(b'\xff'): raise Bad('data behind the vendor image')
  return flash[:128],flash[128:256],flash[IMG:end]
def constants(flash):
  c0,c1,img=parts(flash); body=img[4:-6]
  return dict(STOCK_LEN='%dUL'%len(body),STOCK_SUM='0x%02X'%(sum(body)&255),
    STOCK_CRC='{0x%02X, 0x%02X, 0x%02X, 0x%02X}'%tuple(img[-4:]),STOCK_CONFIG_SUM='0x%02X'%(sum(c0+c1)&255))
def version(flash): return flash[0x304:0x308].hex()
if __name__=='__main__':
  f=open(sys.argv[1],'rb').read()
  try: c0,c1,img=parts(f)
  except Bad as e: sys.exit('NOT USABLE: %s'%e)
  for n,b in (('whole flash',f),('config page 0',c0),('config page 1',c1),('vendor image',img)): print('%-14s%7d bytes  sha256 %s'%(n,len(b),hashlib.sha256(b).hexdigest()))
  print('vendor version',version(f),' second half','erased' if f[REGION:]==b'\xff'*REGION else 'NOT erased'); print(constants(f))
