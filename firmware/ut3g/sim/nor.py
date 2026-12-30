# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""A modeled SPI NOR behind the chip's flash controller, and the inputs of the simulations."""
# UT3G_UPSTREAM: the upstream/ directory build.py made (their 8051 core).  UT3G_STOCK: a 256 KiB backup of a dock, or what
# synthetic.py writes (enough for sim_fork.py).
import os
HERE=os.path.dirname(os.path.abspath(__file__)); UT3G=os.path.dirname(HERE)
import sys; sys.path[:0]=[os.environ['UT3G_UPSTREAM']+'/emulate',UT3G]
import image
full=open(os.environ['UT3G_STOCK'],'rb').read(); image.parts(full)
class Nor:
  def __init__(s,data): s.d=bytearray(data); s.sr=0x1c; s.wel=0; s.log=[]
  def op(s,m):
    x=m.xdata; op=x[0xC8AA]; al=x[0xC8AC]&3; ad=x[0xC8A1]|x[0xC8A2]<<8|x[0xC8AB]<<16; n=x[0xC8A3]<<8|x[0xC8A4]; wr=x[0xC8AD]&1; bo=(x[0xC8AE]<<8|x[0xC8AF])
    ad&=0x3ffff
    if op==6: s.wel=1
    elif op==5: x[0x7000]=s.sr|(2 if s.wel else 0)
    elif op==0x9f: x[0x7000:0x7003]=bytes.fromhex('854012')
    elif op==1: assert wr and s.wel; s.sr=x[0x7000]&0xfc; s.wel=0; s.log.append('WRSR %02X'%s.sr)
    elif op==3: x[0x7000:0x7000+min(n,4096)]=(s.d*2)[ad:ad+min(n,4096)]
    elif op==2:
      if not(wr and s.wel): s.log.append('PP ignored wr=%d wel=%d'%(wr,s.wel)); return
      s.wel=0
      if s.sr&0x1c: s.log.append('PP blocked'); return
      assert (ad&255)+n<=256,(hex(ad),n)
      for i in range(n): s.d[ad+i]&=x[0x7000+((bo+i)&0xfff)]
      s.log.append(('PP',ad,n))
    elif op in(0xd8,0x20,0x52):
      assert s.wel; s.wel=0
      if s.sr&0x1c: s.log.append('ERASE blocked'); return
      z={0xd8:0x10000,0x20:0x1000,0x52:0x8000}[op]; a=ad&~(z-1); s.d[a:a+z]=b'\xff'*z; s.log.append('ERASE %02X @%05X'%(op,a))
    else: raise Exception('opcode %02X'%op)
def summ(log):
  out=[]
  for l in log:
    if isinstance(l,tuple) and out and isinstance(out[-1],list) and out[-1][1]==l[1]: out[-1][1]=l[1]+l[2]; out[-1][2]+=1
    elif isinstance(l,tuple): out.append([l[1],l[1]+l[2],1])
    else: out.append(l)
  return [('PP %05X-%05X (%d pages)'%tuple(o)) if isinstance(o,list) else o for o in out]
