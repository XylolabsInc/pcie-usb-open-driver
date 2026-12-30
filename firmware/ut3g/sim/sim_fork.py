# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Run the built UT3G firmware (UT3G_IMAGE) on the 8051 core with a modeled SPI NOR, link and USB control endpoint."""
import sys,time; sys.path.insert(0,__import__('os').path.dirname(__import__('os').path.abspath(__file__)))
import nor as S
from cpu import CPU8051; from memory import Memory
W=open(S.os.environ['UT3G_IMAGE'],'rb').read(); FW=W[4:-6]
full=S.full; WATCH={0xB480:'PERST',0xC656:'3V3',0xC657:'SLOT2',0xC65B:'OE1',0xC65C:'OE2',0xE764:'TRAIN',0xC659:'LANE',0xCA06:'NEXT',0xCC31:'CPURST',0xC20E:'RXPLL'}
class Lag(S.Nor):
  """the buffer shows a read only at the second identical command"""
  last=None
  def op(s,m):
    x=m.xdata
    if x[0xC8AA]==3:
      k=bytes(x[0xC8A1:0xC8A5])+bytes([x[0xC8AB]])
      if s.last!=k: s.last=k; return
    else: s.last=None
    super().op(m)
class Dev:
  def __init__(s,flash,nor=S.Nor,rom_perst=0,xd=None):
    s.nor=nor(flash); s.m=m=Memory(); m.load_firmware(FW); s.c=c=CPU8051(); s.log=[]; s.edges=0; s.ms=0; s.reset=False; s.host_ok=True; s.link=True
    if xd is not None: m.xdata[:]=xd
    else: m.xdata[0xB480]=rom_perst
    for f in('read_code','read_xdata','write_xdata','read_idata','write_idata','read_sfr','write_sfr','read_bit','write_bit'): setattr(c,f,getattr(m,f))
    def go(a,v):
      if v&1: s.nor.op(m)
      m.xdata[0xC8A9]=0
    m.xdata_write_hooks[0xC8A9]=go
    def t0(a,v):
      if v==1: s.ms+=(m.xdata[0xCC12]<<8|m.xdata[0xCC13])//2
    m.xdata_write_hooks[0xCC11]=t0; m.xdata_read_hooks[0xCC11]=lambda a:2
    m.xdata_write_hooks[0x9091]=lambda a,v:m.xdata.__setitem__(a,m.xdata[a]&~v)
    m.xdata_read_hooks[0xB450]=lambda a:0x78 if s.link and m.xdata[0xE764]&0xC and m.xdata[0xC659]&1 and m.xdata[0xC656]&0x20 and not m.xdata[0xB480]&1 else 0
    def w(a):
      def f(a,v):
        o=m.xdata[a]
        if m.sfr[0x13]: return
        if a==0xB480 and o&1 and not v&1: s.edges+=1
        if o!=v: s.log.append('%6dms %s %02X>%02X'%(s.ms,WATCH[a],o,v))
        m.xdata[a]=v
        if a==0xCC31 and v&1: s.reset=True
      return f
    for a in WATCH: m.xdata_write_hooks[a]=w(a)
    c.pc=0
  def run(s,n=2000000,until=None):
    for i in range(n):
      if s.reset or (until and i%64==0 and until()): return True
      s.c.step()
    return False
  def boot(s): assert s.run(until=lambda:s.m.sfr[0x28]&0x80),hex(s.c.pc); return s
  def ctl(s,bm,rq,val=0,idx=0,ln=0):
    x=s.m.xdata; x[0xC802]=1; x[0x9101]=2; x[0x9091]=1; x[0x9104:0x910C]=bytes([bm,rq,val&255,val>>8,idx&255,idx>>8,ln&255,ln>>8]); s.c._ext0_pending=True
    assert s.run(until=lambda:not s.c.in_interrupt and not s.c._ext0_pending),hex(s.c.pc)
  def st(s): b=bytes(s.m.xdata[0x5E00:0x5E1C]); return dict(magic=b[:4],boots=b[4],rel=b[5],ref=b[6],proven=b[7],restore=b[8],ltssm=b[9])
def flash_new():
  """what our writes leave: configs and the fork in region 0, a stock copy in region 1"""
  w=W
  a=bytearray(b'\xff'*0x40000); a[:0x100]=full[:0x100]; a[0x100:0x100+len(w)]=w; a[0x20000:0x40000]=full[:0x20000]; return bytes(a)
if __name__=='__main__':
  F=flash_new()
  for rp in(0,1):
    d=Dev(F,rom_perst=rp).boot(); print('boot, ROM leaves PERST#=%d'%rp,d.st(),'edges',d.edges); print('  '+'\n  '.join(d.log)); assert d.edges==0 and d.m.xdata[0xB480]==1
  d.log.clear(); d.ctl(0,9,1); d.ctl(0x40,0xF3,0); print('F3 off before release',d.st()['ref'],'edges',d.edges); assert d.edges==0 and d.st()['ref']==1
  d.ctl(0x40,0xF3,2); assert d.st()['ref']==2 and d.edges==0
  d.ctl(0x40,0xF3,1); print('F3 on',d.st(),'edges',d.edges,'\n  '+'\n  '.join(d.log)); assert d.edges==1 and d.st()['ltssm']==0x78 and d.m.xdata[0xB480]==0
  n=len(d.log)
  for v in(1,0,1): d.ctl(0x40,0xF3,v)
  print('F3 on/off/on again',d.st(),'edges',d.edges,d.log[n:]); assert d.log[n:]==[] and d.edges==1
  d.ctl(0x40,0xF3,2); assert d.edges==1 and d.m.xdata[0xB480]==0; print('retrain',d.st(),d.log[n:])
  # CPU restart with the link up, and with the engine cleared
  x=bytearray(d.m.xdata); e=Dev(F,xd=x).boot(); print('warm restart',e.st(),'edges',e.edges,e.log); assert e.edges==0 and e.m.xdata[0xB480]==0 and e.st()['rel']==1
  x[0xE764]=0; x[0xB480]=1; e=Dev(F,xd=x).boot(); e.ctl(0,9,1); e.ctl(0x40,0xF3,1); print('restart, engine cleared: release refused',e.st(),'edges',e.edges); assert e.edges==0
  e.ctl(0x40,0xF3,1,0x5046); assert e.edges==1; print('forced release ok')
  x[0xB480]=0; e=Dev(F,xd=x).boot(); assert e.m.xdata[0xB480]==0 and e.edges==0 and not any('PERST' in l for l in e.log); print('restart after a release, engine cleared: PERST# not touched')
  # a flash that answers 00 or FF only does not count as proven
  for v in(0,255):
    d=Dev(bytes([v])*0x40000).boot(); assert d.st()['proven']==255
  print('dead flash: rescue stays armed')
  # proven mark, dead man, restore
  t=time.time(); d=Dev(F,nor=Lag).boot(); d.ctl(0,9,1); d.ctl(0x40,0xF6,2,0x5046); d.run(3000000,until=lambda:d.st()['proven']==0); print('mark proven',d.st(),d.nor.log,'SR %02X'%d.nor.sr); assert d.st()['proven']==0 and d.nor.sr==0x1c
  P=bytes(d.nor.d); d=Dev(P).boot(); d.run(400000); assert d.nor.log==[] and d.st()['proven']==0; print('proven: no dead man, idle ok')
  d=Dev(F).boot(); d.ctl(0,9,1); d.ctl(0x40,0xF6,1,0x1234); d.run(300000); assert d.nor.log==[]; print('F6 without the word ignored')
  for at in(0x20010,0x20000+len(full[:0x20000].rstrip(b'\xff'))-1):
    bad=bytearray(F); bad[at]^=1; d=Dev(bytes(bad)).boot(); d.ctl(0,9,1); d.ctl(0x40,0xF6,1,0x5046); d.run(60000000,until=lambda:d.st()['restore']>1); assert d.st()['restore']==0x81 and d.nor.log==[]
  print('bad config or CRC32 in the copy: nothing erased')
  bad=bytearray(F); bad[0x30000]^=1; d=Dev(bytes(bad)).boot(); d.ctl(0,9,1); d.ctl(0x40,0xF6,1,0x5046); ok=d.run(60000000,until=lambda:d.st()['restore']>1); print('bad copy',d.st(),d.nor.log,'%.0fs'%(time.time()-t)); assert d.st()['restore']==0x81 and d.nor.log==[]
  for N in(S.Nor,Lag):
    d=Dev(F,nor=N).boot(); ok=d.run(200000000,until=lambda:d.st()['restore']>1 and d.reset); print('dead man',N.__name__,d.ms,'ms',d.st(),[l for l in S.summ(d.nor.log)],'SR %02X'%d.nor.sr,'CPU reset',d.reset,d.log[-2:],'%.0fs'%(time.time()-t))
    assert [l for l in d.nor.log if l[0]=='PP'][-1]==('PP',0x100,128)
    assert bytes(d.nor.d[:0x20000])==full[:0x20000] and bytes(d.nor.d[0x20000:])==full[:0x20000] and d.edges==0 and d.nor.sr==0x1c
  # a flash that refuses one page: three tries, status 82, armed again; it heals and the next round restores
  class Bad(S.Nor):
    broken=True
    def op(s,m):
      if s.broken and m.xdata[0xC8AA]==2 and m.xdata[0xC8A2]==0x40: s.wel=0; return
      super().op(m)
  d=Dev(F,nor=Bad).boot(); d.m.xdata[0x5E0A:0x5E0C]=(1795).to_bytes(2,'little'); d.run(200000000,until=lambda:d.st()['restore']>1); print('worn page',d.st()['restore'],[l for l in d.nor.log if 'ERASE' in l],'reset',d.reset); assert d.st()['restore']==0x82 and not d.reset
  d.nor.broken=False; d.run(300000); assert not d.reset; d.m.xdata[0x5E0A:0x5E0C]=(1795).to_bytes(2,'little'); d.run(200000000,until=lambda:d.reset); assert bytes(d.nor.d[:0x20000])==full[:0x20000] and d.st()['restore']==2; print('second round restored it')
  # signs of a host, each alone: SET_CONFIGURATION, SET_INTERFACE, a vendor read.  Descriptors and an address are none
  for rq,seen in(((0,9,1),1),((1,11,0),1),((0xC0,0xE4,0x5E00,0,28),1),((0x80,6,0x0100,0,18),0),((0,5,7),0)):
    h=Dev(F).boot(); h.ctl(*rq); tk=lambda:int.from_bytes(h.m.xdata[0x5E0A:0x5E0C],'little')
    h.run(2000); t0=tk(); h.run(20000); t1=tk(); print('   ',rq,'ticks',t0,t1); assert h.nor.log==[] and (t1==t0<=1 if seen else t0+50<t1<1800),(rq,t0,t1)
  print('host seen: configuration, interface, vendor request')
  # stock already back and the restart did not take: no erase; a stale status does not disarm the timer
  G=full[:0x20000]*2; x=bytearray(d.m.xdata); assert x[0x5E08]==2; d=Dev(G,xd=x).boot(); assert d.st()['restore']==0
  assert d.run(200000000,until=lambda:d.st()['restore']>1 and d.reset); print('stock already back',d.nor.log,d.st()); assert d.nor.log==[] and d.st()['restore']==2
  # interrupts left on by a restart are off before the first write
  d=Dev(F); d.m.sfr[0x28]=0x87; d.m.sfr[0x13]=1; d.m.sfr[0x50]=0x18; d.run(4); assert (d.m.sfr[0x28],d.m.sfr[0x13],d.m.sfr[0x50])==(0,0,0); d.boot(); assert d.m.sfr[0x28]==0x81; print('IE cleared at start, 81 after')
  # deepest stack: main loop, then F3 in the interrupt
  d=Dev(F).boot(); top=[0]; o=d.c.push
  def push(v): o(v); top[0]=max(top[0],d.m.sfr[1])
  d.c.push=push; d.run(20000); d.ctl(0,9,1); d.ctl(0x40,0xF3,1); d.ctl(0x80,6,0x0302,0,64); print('deepest SP %02X'%top[0]); assert top[0]<0xF0
  # timer 0 never fires: main() still reaches its loop
  d=Dev(F); d.m.xdata_read_hooks[0xCC11]=lambda a:0; t=time.time(); assert d.run(400000000,until=lambda:d.m.sfr[0x28]&0x80); print('dead timer: loop reached, %.0fs'%(time.time()-t))
  print('ALL OK')
