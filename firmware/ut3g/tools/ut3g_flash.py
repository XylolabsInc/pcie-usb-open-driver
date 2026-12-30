#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Write the UT3G's flash through the stock firmware's own update commands, compare, and put the block protection back.

  ut3g_flash.py /dev/sgN BACKUP_256K IMAGE STEP [--go]

BACKUP_256K is the backup of this very dock, IMAGE a .bin of build.py with its .json beside it, built for that backup.

STEP: copy      stock configs + image into region 1 (0x20000); region 0, which boots, is not touched
      fork      stock configs + the open firmware into region 0; refuses unless region 1 holds a verified copy
      stock     stock configs + image into region 0 (rollback while the stock firmware still runs)
      protect   set the block-protect bits (status 1C)
      verify    read all 256 KiB twice and name the state
      activate  e8 50: the stock firmware restarts itself from flash
Without --go only the commands are printed; nothing is sent."""
import ctypes,fcntl,hashlib,json,os,struct,sys,time
sys.path.insert(0,os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import image,stock_read as sgro
class Dev(sgro.Dev):
  def out(s,cdb,data=b'',timeout=90000):
    c=(ctypes.c_ubyte*len(cdb))(*cdb); buf=(ctypes.c_ubyte*max(len(data),1))(*data); sb=(ctypes.c_ubyte*32)(); h=sgro.Hdr()
    h.interface_id=ord('S'); h.dxfer_direction=-2 if data else -1; h.cmd_len=len(cdb); h.mx_sb_len=32; h.dxfer_len=len(data)
    h.dxferp=ctypes.addressof(buf) if data else None; h.cmdp=ctypes.addressof(c); h.sbp=ctypes.addressof(sb); h.timeout=timeout
    fcntl.ioctl(s.fd,0x2285,h)
    if h.status or h.host_status or h.driver_status or h.resid: raise IOError('cdb %s status %x host %x drv %x resid %d sense %s'%(cdb.hex(),h.status,h.host_status,h.driver_status,h.resid,bytes(sb).hex()))
  def dump(s):
    out=bytearray()
    with s:
      for a in range(0,0x40000,4096):
        s.spi(3,a,4096)
        for o in range(0,4096,240): out+=s.rd(0x7000+o,min(240,4096-o))
    return bytes(out)
  def dump2(s):
    a,b=s.dump(),s.dump(); assert a==b,'two reads differ'; return a
  def sr(s):
    with s: s.spi(5,n=1,alen=4); s.spi(5,n=1,alen=4); return s.rd(0x7000)[0]
  def protect(s):
    v=s.sr(); assert not v&3,'status %02X'%v
    with s:
      for op,n,mode in ((0x06,0,0),(0x01,1,1)):
        if op==1:
          s.cmd(struct.pack('>BBBHB',0xe5,v&0x60|0x1C,0x50,0x7000,0)); assert s.rd(0x7000)[0]==v&0x60|0x1C
        for a,x in ((0xC8AD,mode),(0xC8AE,0),(0xC8AF,0),(0xC8AA,op),(0xC8AC,4),(0xC8A1,0),(0xC8A2,0),(0xC8AB,0),(0xC8A3,0),(0xC8A4,n)): s.wr(a,x)
        assert s.rd(0xC8AA)[0]==op
        s.wr(0xC8A9,1)
        for _ in range(2000):
          if not s.rd(0xC8A9)[0]&1: break
        else: raise TimeoutError('spi busy')
      s.wr(0xC8AD,0)
    time.sleep(.1); r=s.sr(); print('status register %02X -> %02X'%(v,r)); assert r==v&0x60|0x1C
def plan(step,stock,fork):
  c0,c1,img=image.parts(stock); pad=fork+b'\xff'*(-len(fork)%512)
  if step=='activate': return [(struct.pack('>BB13x',0xe8,0x50),b'')]
  r=1 if step=='copy' else 0; body=pad if step=='fork' else img
  l=[(struct.pack('>BBB12x',0xe1,0x50|r,0),c0),(struct.pack('>BBB12x',0xe1,0x50|r,1),c1),(struct.pack('>BBI',0xe3,0x50|r,len(body[:0xff00])),body[:0xff00])]
  if body[0xff00:]: l.append((struct.pack('>BBI',0xe3,0xd0|r,len(body[0xff00:])),body[0xff00:]))
  return l
def expect(stock,fork):
  blank=b'\xff'*0x20000; f=(stock[:0x100]+fork).ljust(0x20000,b'\xff'); s=stock[:0x20000]
  return {'stock, region 1 blank':s+blank,'stock, stock copy in region 1':s+s,'fork, stock copy in region 1':f+s}
def name(d,stock,fork):
  for k,v in expect(stock,fork).items():
    if v==d: return k
  return 'UNKNOWN'
if __name__=='__main__':
  dev,sp,fp,step=sys.argv[1:5]; go='--go' in sys.argv
  stock,fork=open(sp,'rb').read(),open(fp,'rb').read()
  try: known=image.constants(stock)
  except image.Bad as e: sys.exit('refused: the backup is not usable: %s'%e)
  if step in('copy','fork','activate'):                 # not for "stock": the way back must not depend on our image
    made=json.load(open(os.path.splitext(fp)[0]+'.json'))
    if hashlib.sha256(fork).hexdigest()!=made['sha256']: sys.exit('refused: the image is not the one its .json describes')
    if made['constants']!=known: sys.exit('refused: this image was built for another backup; its rescue would not accept the copy on this dock')
  n=int.from_bytes(fork[:4],'little'); assert len(fork)==n+10 and n<=0x4000 and fork[4+n]==0xA5 and sum(fork[4:4+n])&255==fork[5+n]
  import zlib; assert zlib.crc32(fork[4:4+n])==int.from_bytes(fork[6+n:10+n],'little')
  if step in('copy','fork','stock','activate'):
    p=plan(step,stock,fork)
    for c,d in p: print('  cdb',c.hex(' '),'| out',len(d),'bytes',hashlib.sha256(d).hexdigest()[:16] if d else '')
  if not go and step!='verify': print('dry run, nothing sent'); sys.exit()
  d=Dev(dev)
  if step=='verify': x=d.dump2(); print(name(x,stock,fork),hashlib.sha256(x).hexdigest(),'SR %02X'%d.sr()); sys.exit()
  if step=='protect': d.protect(); sys.exit()
  if step!='stock':
    x=d.dump2(); k=name(x,stock,fork); print('before:',k)
    need={'copy':('stock, region 1 blank','stock, stock copy in region 1'),'fork':('stock, stock copy in region 1','fork, stock copy in region 1'),'activate':('fork, stock copy in region 1','stock, stock copy in region 1')}[step]
    half=step=='copy' and x[:0x20000]==stock[:0x20000]   # a copy that stopped halfway; its first command erases region 1 again
    assert k in need or half,'refused: flash holds '+k
  if step=='activate': d.out(*p[0]); print('sent'); sys.exit()
  advice='region 0 is untouched and still boots: run "copy" again' if step=='copy' else 'KEEP THE DOCK ON AND CONNECTED, restart nothing; run "stock --go" next'
  try:
    for c,b in p: t=time.time(); d.out(c,b); print('  sent',c.hex(' '),'%.1fs'%(time.time()-t),flush=True)
    time.sleep(.5); x=d.dump2(); k=name(x,stock,fork); print('after:',k,hashlib.sha256(x).hexdigest(),'SR %02X'%d.sr())
  except BaseException: print('\nNOT FINISHED. '+advice+'\n',flush=True); raise
  if not (x[:0x20000]==stock[:0x20000] if step=='stock' else k=={'copy':'stock, stock copy in region 1','fork':'fork, stock copy in region 1'}[step]):
    print('MISMATCH. '+advice,flush=True); os.makedirs('/tmp/ut3g',exist_ok=True); open('/tmp/ut3g/bad-%s.bin'%step,'wb').write(x); print('dump kept'); sys.exit(1)
  try: d.protect()
  except BaseException: print('\nThe flash is right, but its write protection is still off: run "protect --go"\n',flush=True); raise
