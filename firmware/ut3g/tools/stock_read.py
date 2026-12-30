#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Read the flash and registers of an ASM2464PD dock with stock firmware.  Only flash commands that read are sent.

  stock_read.py /dev/sgN id | regs | dump SIZE FILE"""
import ctypes, fcntl, os, struct, sys, time, hashlib
class Hdr(ctypes.Structure):
  _fields_=[('interface_id',ctypes.c_int),('dxfer_direction',ctypes.c_int),('cmd_len',ctypes.c_ubyte),('mx_sb_len',ctypes.c_ubyte),
    ('iovec_count',ctypes.c_ushort),('dxfer_len',ctypes.c_uint),('dxferp',ctypes.c_void_p),('cmdp',ctypes.c_void_p),('sbp',ctypes.c_void_p),
    ('timeout',ctypes.c_uint),('flags',ctypes.c_uint),('pack_id',ctypes.c_int),('usr_ptr',ctypes.c_void_p),('status',ctypes.c_ubyte),
    ('masked_status',ctypes.c_ubyte),('msg_status',ctypes.c_ubyte),('sb_len_wr',ctypes.c_ubyte),('host_status',ctypes.c_ushort),
    ('driver_status',ctypes.c_ushort),('resid',ctypes.c_int),('duration',ctypes.c_uint),('info',ctypes.c_uint)]
READ_OPS={0x03:'READ',0x9F:'RDID',0x05:'RDSR',0x35:'RDSR2',0x5A:'SFDP'}
class Dev:
  def __init__(s,path):
    s.fd=os.open(path,os.O_RDWR)
    v=open('/sys/class/scsi_generic/%s/device/model'%os.path.basename(path)).read()
    assert v.startswith('ASM246X'),v
    s.c805=s.rd(0xC805)[0]
  def __enter__(s): s.wr(0xC805,s.c805&~6|2); return s
  def __exit__(s,*a): s.wr(0xC805,s.c805)
  def cmd(s,cdb,n=0):
    c=(ctypes.c_ubyte*len(cdb))(*cdb); buf=(ctypes.c_ubyte*max(n,1))(); sb=(ctypes.c_ubyte*32)()
    h=Hdr(); h.interface_id=ord('S'); h.dxfer_direction=-3 if n else -1; h.cmd_len=len(cdb); h.mx_sb_len=32; h.dxfer_len=n
    h.dxferp=ctypes.addressof(buf) if n else None; h.cmdp=ctypes.addressof(c); h.sbp=ctypes.addressof(sb); h.timeout=5000
    fcntl.ioctl(s.fd,0x2285,h)
    if h.status or h.host_status or h.driver_status: raise IOError('cdb %s status %x host %x drv %x sense %s'%(cdb.hex(),h.status,h.host_status,h.driver_status,bytes(sb).hex()))
    return bytes(buf[:n-h.resid]) if n else b''
  def rd(s,a,n=1,bank=0): return s.cmd(struct.pack('>BBBHB',0xe4,n,0x50|bank,a,0),n)
  def wr(s,a,v):
    assert 0xC8A0<=a<=0xC8AF or (a==0xC805 and v&~6==s.c805&~6)   # SPI controller registers, and the select bits of C805
    s.cmd(struct.pack('>BBBHB',0xe5,v,0x50,a,0))
  def spi(s,op,addr=0,n=1,alen=7):
    assert op in READ_OPS
    for a,v in ((0xC8AD,0),(0xC8AE,0),(0xC8AF,0),(0xC8AA,op),(0xC8AC,alen),(0xC8A1,addr&255),(0xC8A2,addr>>8&255),(0xC8AB,addr>>16&255),(0xC8A3,n>>8),(0xC8A4,n&255)): s.wr(a,v)
    # nothing starts unless the controller holds exactly this read
    assert s.rd(0xC8AA)[0]==op and s.rd(0xC8AD)[0]&1==0
    s.wr(0xC8A9,1)
    for _ in range(2000):
      if not s.rd(0xC8A9)[0]&1: return
    raise TimeoutError('spi busy')
if __name__=='__main__':
  d=Dev(sys.argv[1]); m=sys.argv[2]
  if m=='regs':
    for a,n in ((0x07F0,6),(0xC8A0,16),(0xC620,28),(0xC650,16),(0xB450,1),(0xB480,16),(0xB401,8),(0xB430,8),(0xCA06,1),(0xCA81,1),(0xCC33,1),(0xC805,1),(0xC659,1),(0xE764,2),(0xC656,1),(0xC8FF,1)):
      print('%04X x%-2d %s'%(a,n,d.rd(a,n).hex(' ')))
  elif m=='id':
   with d:
    before=d.rd(0xC8A0,16); d.spi(0x9F,n=3,alen=4); print('RDID',d.rd(0x7000,3).hex()); d.spi(0x05,n=1,alen=4); print('SR',d.rd(0x7000,1).hex())
    print('before',before.hex(),'after',d.rd(0xC8A0,16).hex())
  elif m=='dump':
   with d:
    size=int(sys.argv[3],0); out=bytearray(); step=4096; t=time.time()
    for a in range(0,size,step):
      d.spi(0x03,a,step)
      for o in range(0,step,240): out+=d.rd(0x7000+o,min(240,step-o))
    open(sys.argv[4],'wb').write(out); print(len(out),hashlib.sha256(out).hexdigest(),'%.1fs'%(time.time()-t))
