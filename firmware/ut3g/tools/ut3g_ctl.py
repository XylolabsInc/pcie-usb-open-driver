#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Talk to a UT3G with the open firmware (3801:0001) over usbfs control requests.

  ut3g_ctl.py status | release | retrain | rd ADDR [N] | wr ADDR VAL | proven | restore | reboot-rom
release    the one PERST# release of this boot (0xF3 on)
restore    copy the stock firmware from region 1 back to region 0, wait, name the result
reboot-rom restart from flash (CA06 bit 0 off, then CC31), as the stock firmware does after an update"""
import array,ctypes,fcntl,glob,os,struct,sys,time
class Ctl(ctypes.Structure): _fields_=[('rt',ctypes.c_ubyte),('rq',ctypes.c_ubyte),('val',ctypes.c_ushort),('idx',ctypes.c_ushort),('len',ctypes.c_ushort),('timeout',ctypes.c_uint),('data',ctypes.c_void_p)]
CONTROL=0xC0185500
class Dev:
  def __init__(s):
    l=[p for p in glob.glob('/sys/bus/usb/devices/*') if os.path.exists(p+'/idVendor') and (open(p+'/idVendor').read().strip(),open(p+'/idProduct').read().strip())==('3801','0001')]
    assert len(l)==1,l
    rd=lambda f:open(l[0]+'/'+f).read().strip()
    s.name=rd('product'); s.speed=rd('speed'); s.path='/dev/bus/usb/%03d/%03d'%(int(rd('busnum')),int(rd('devnum'))); assert 'ut3g' in s.name,s.name
    s.fd=os.open(s.path,os.O_RDWR)
  def ctl(s,rt,rq,val=0,idx=0,n=0,timeout=8000):
    b=(ctypes.c_ubyte*max(n,1))(); r=fcntl.ioctl(s.fd,CONTROL,Ctl(rt,rq,val,idx,n,timeout,ctypes.addressof(b))); return bytes(b[:r]) if n else b''
  def rd(s,a,n=1): return s.ctl(0xC0,0xE4,a,0,n)
  def wr(s,a,v): s.ctl(0x40,0xE5,a,v)
  def st(s):
    b=s.rd(0x5E00,28); assert b[:4]==b'UT3G',b
    return dict(boots=b[4],releases=b[5],refused=b[6],proven=b[7]==0,restore=b[8],ltssm='%02X'%b[9],ticks=int.from_bytes(b[10:12],'little'),snap=b[12:].hex(' '))
if __name__=='__main__':
  d=Dev(); m=sys.argv[1]; print(d.path,d.name,d.speed,'Mb/s')
  if m=='release': d.ctl(0x40,0xF3,1)
  elif m=='retrain': d.ctl(0x40,0xF3,2)
  elif m=='rd': print(d.rd(int(sys.argv[2],16),int(sys.argv[3]) if len(sys.argv)>3 else 1).hex(' ')); sys.exit()
  elif m=='wr': d.wr(int(sys.argv[2],16),int(sys.argv[3],16))
  elif m=='proven': d.ctl(0x40,0xF6,2,0x5046); time.sleep(1)
  elif m=='restore':
    print('the dock does not answer while it writes its flash: KEEP IT ON',flush=True); t=time.time(); r=1
    try: d.ctl(0x40,0xF6,1,0x5046)
    except OSError as e: print('  busy, no answer to the request (%s)'%e,flush=True)   # the writing can start before the answer
    while time.time()-t<600:
      time.sleep(2)
      try: r=d.st()['restore']
      except OSError as e: r=1; print('  busy after %.0f s (%s)'%(time.time()-t,e),flush=True); continue
      if r>1: break
    print({0:'the dock did not take the request',1:'NOT FINISHED: keep the dock on and look at "status"',2:'stock firmware is back in region 0, compared',0x81:'FAILED 129: the stock copy is not usable; nothing was erased',0x82:'FAILED 130: keep the dock on and run "restore" again'}.get(r,'FAILED %d'%r))
  elif m=='reboot-rom':
    if d.st()['releases'] and '--force' not in sys.argv: sys.exit('refused: PERST# was released in this boot; a restart may give the endpoint a second edge (--force)')
    d.wr(0xCA06,d.rd(0xCA06)[0]&0xFE); d.wr(0xCC31,1); sys.exit()
  print(d.st(),'LTSSM now',d.rd(0xB450).hex(),'PERST',d.rd(0xB480).hex())
