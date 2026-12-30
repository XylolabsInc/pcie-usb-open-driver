#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Bring up the PCIe link of a UT3G with the open firmware, everything logged.

  ut3g_link.py snapshot            registers only, changes nothing
  ut3g_link.py scan                config space behind a trained link (writes bus numbers of the bridges)
  ut3g_link.py try --go            snapshot, the ONE PERST# release of this boot, LTSSM trace, snapshot, scan, BAR sizes

Refuses the release when this boot has already had one.  Output goes to stdout and to a JSON file in /tmp/ut3g."""
import json,os,struct,sys,time
import ut3g_ctl
REGS=[('PERST',0xB480,2),('LTSSM',0xB450,1),('LINKW_B431',0xB430,4),('LANES_B434',0xB434,5),('B400',0xB400,16),('B4AE',0xB4AE,2),('B480',0xB480,16),
  ('LINK_B22A',0xB22A,2),('B234',0xB234,5),('STATUS_B296',0xB296,1),('SLOT_C650',0xC650,16),('TRAIN_E764',0xE760,8),('GPIO',0xC620,28),('CA00',0xCA00,8),('CA81',0xCA81,1),
  ('CPU_CC30',0xCC30,12),('C200_PHY',0xC200,64),('USB_91C0',0x91C0,1),('B200',0xB200,64),('E300',0xE300,32)]
LT={0x00:'Detect.Quiet',0x01:'Detect.Active',0x78:'L0'}
log=[]
def say(*a):
  l='%8.3f '%(time.time()-T0)+' '.join(str(x) for x in a); print(l,flush=True); log.append(l)
class Tlp(Exception): pass
class Link(ut3g_ctl.Dev):
  def snap(s,tag):
    say('== snapshot',tag); say('status',s.st())
    for n,a,k in REGS: say('%-11s %04X  %s'%(n,a,s.rd(a,k).hex(' ')))
  def f0(s,fmt,addr,val=0,be=15):
    s.ctlw(0xF0,fmt|be<<8,0,struct.pack('<III',addr&0xffffffff,addr>>32,val))
  def ctlw(s,rq,val,idx,data):
    import ctypes,fcntl
    b=(ctypes.c_ubyte*len(data))(*data); fcntl.ioctl(s.fd,ut3g_ctl.CONTROL,ut3g_ctl.Ctl(0x40,rq,val,idx,len(data),8000,ctypes.addressof(b)))
  def cfg(s,bus,reg,val=None,dev=0,size=4,tries=5):
    addr=bus<<24|dev<<19|(reg&~3); be=((1<<size)-1)<<(reg&3); sh=8*(reg&3)
    for t in range(tries):
      s.f0((4 if val is None else 0x44)|(bus>0),addr,0 if val is None else val<<sh,be)
      r=s.ctl(0xC0,0xF0,0,0,8); cs=r[4]>>5
      if r[7]==0 and cs==0: return (struct.unpack('<I',r[:4])[0]>>sh)&((1<<8*size)-1)
      if cs==1 and r[7]==0: raise Tlp('UR')
      time.sleep(.05)
    raise Tlp('no completion: engine %02X, completion status %d'%(r[7],cs))
  def caps(s,bus):
    out={}
    try:
      p=s.cfg(bus,0x34,size=1)&0xFC
      while p and p not in out.values() and len(out)<20:
        v=s.cfg(bus,p); out['%02X@%02X'%(v&255,p)]=p
        if v&255==0x10:
          c,st=s.cfg(bus,p+0x0C),s.cfg(bus,p+0x10); say('  bus',bus,'PCIe cap: max Gen%d x%d, now Gen%d x%d, training %d, LnkSta %04X'%(c&15,c>>4&63,st>>16&15,st>>20&63,st>>27&1,st>>16))
        p=v>>8&0xFC
    except Tlp as e: say('  caps stop:',e)
    return list(out)
  def scan(s):
    """walk down: number each bridge, open no window; return the bus of the first endpoint"""
    bus=0
    while bus<8:
      hit=None
      for dev in range(0,4 if bus else 1):
        try: v=s.cfg(bus,0,dev=dev)
        except Tlp as e: say('bus',bus,'dev',dev,e); continue
        if v in(0xffffffff,0): say('bus',bus,'dev',dev,'id %08X'%v); continue
        ht=s.cfg(bus,0x0E,dev=dev,size=1); cl=s.cfg(bus,8,dev=dev); say('bus %d dev %d id %04x:%04x class %06X header %02X'%(bus,dev,v&0xffff,v>>16,cl>>8,ht))
        if dev==0 and hit is None: hit=(v,ht)
      if hit is None: say('nothing on bus',bus); return None
      say('  capabilities',s.caps(bus))
      if hit[1]&0x7f!=1: return bus
      s.cfg(bus,0x18,bus|(bus+1)<<8|0xff<<16,size=3); bus+=1; time.sleep(.05)
  def bars(s,bus):
    say('config 000-0FF of bus',bus)
    for a in range(0,256,16): say('  %03X '%a+' '.join('%08x'%s.cfg(bus,a+i) for i in range(0,16,4)))
    cmd=s.cfg(bus,4,size=2); old=[s.cfg(bus,0x10+4*i) for i in range(6)]; s.cfg(bus,4,cmd&~7,size=2); new=[]
    try:
      for i in range(6): s.cfg(bus,0x10+4*i,0xffffffff)
      new=[s.cfg(bus,0x10+4*i) for i in range(6)]
    finally:
      for i in range(6): s.cfg(bus,0x10+4*i,old[i])
      s.cfg(bus,4,cmd,size=2)
    i=0; res={}
    while i<6 and new:
      wide=new[i]&6==4 and i<5; m=(new[i]&~15)|(new[i+1]<<32 if wide else 0)
      if m: res['BAR%d'%i]=((~m+1)&((1<<(64 if wide else 32))-1),'64' if wide else '32','pref' if new[i]&8 else '')
      i+=2 if wide else 1
    for k,(n,w,p) in res.items(): say('  %s %d MiB %s-bit %s'%(k,n>>20,w,p))
    say('  restored:',[s.cfg(bus,0x10+4*i) for i in range(6)]==old,'command %04X'%s.cfg(bus,4,size=2)); return {k:v[0] for k,v in res.items()}
def trace(d,secs):
  """LTSSM and link bytes as fast as USB allows; print changes only"""
  t=time.time(); last=None; n=0
  while time.time()-t<secs:
    v=(d.rd(0xB450)[0],d.rd(0xB431)[0],d.rd(0xB480)[0]); n+=1
    if v!=last: say('LTSSM %02X %s  B431 %02X  PERST# %s'%(v[0],LT.get(v[0],''),v[1],'asserted' if v[2]&1 else 'released')); last=v
  say(n,'samples in %.1f s'%secs); return last[0]
T0=time.time()
def main():
  m=sys.argv[1]; d=Link(); say(d.path,d.name,d.speed,'Mb/s',time.strftime('%F %T')); out={}
  try:
    if m=='snapshot': d.snap('now'); trace(d,2)
    elif m=='scan': b=d.scan(); out['bus']=b; b is not None and out.update(d.bars(b))
    elif m=='try':
      d.snap('before'); trace(d,2); st=d.st()
      if st['releases']: sys.exit('refused: this boot has already released PERST#')
      if not d.rd(0xB480)[0]&1: sys.exit('refused: PERST# is not asserted')
      if '--go' not in sys.argv: sys.exit('no --go: stopped before the release')
      say('RELEASE'); d.ctl(0x40,0xF3,1,timeout=10000); say('request returned',d.st()); lt=trace(d,10); d.snap('after')
      if lt==0x78: b=d.scan(); out['bus']=b; b is not None and out.update(d.bars(b)); d.snap('after the scan')
      else: say('NO LINK, LTSSM %02X; no config access tried'%lt)
  finally:
    os.makedirs('/tmp/ut3g',exist_ok=True); p='/tmp/ut3g/link-%s-%s.json'%(m,time.strftime('%H%M%S')); open(p,'w').write(json.dumps({'log':log,'result':out},indent=1)); print('log',p)
if __name__=='__main__': main()
