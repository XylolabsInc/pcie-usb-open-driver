# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""Backup checks and flash commands, with a made-up vendor image.  UT3G_STOCK=BACKUP runs the same on a real one."""
import contextlib,ctypes,hashlib,io,json,os,runpy,subprocess,sys,tempfile,unittest
from unittest import mock
from pathlib import Path
UT3G=Path(__file__).resolve().parents[1]
sys.path[:0]=[str(UT3G),str(UT3G/'tools'),str(UT3G/'sim')]
import image,synthetic,ut3g_flash as F
class Base(unittest.TestCase):
  @classmethod
  def setUpClass(c):
    p=os.environ.get('UT3G_STOCK'); c.stock=open(p,'rb').read() if p else synthetic.flash(); c.fork=image.wrap(b'\x02\x00\x42'+bytes(11340))
class Image(Base):
  def test_every_damage_is_refused(s):
    n=len(image.parts(s.stock)[2])
    for at in (5,0x7F,0x85,0xFE,0x100,0x5000,0x100+n-6,0x100+n-5,0x100+n-1,0x100+n):
      b=bytearray(s.stock); b[at]^=1
      with s.assertRaises(image.Bad,msg=hex(at)): image.parts(bytes(b))
    with s.assertRaises(image.Bad): image.parts(s.stock[:-1])
  def test_images_our_rescue_cannot_check_are_refused(s):
    for size in (128*700+119,0x1EF00): # trailer across a page; too long
      f=(s.stock[:256]+image.wrap(bytes(size))).ljust(image.SIZE,b'\xff')
      with s.assertRaises(image.Bad): image.parts(f)
class Plan(Base):
  def writes(s,step):
    """carry the commands out on a model of the vendor's update: E1 50/51 erases a region at slot 0, E3 programs"""
    f=bytearray(s.stock[:0x20000]+(b'\xff'*0x20000 if step=='copy' else s.stock[:0x20000]))
    for c,d in F.plan(step,s.stock,s.fork):
      r=(c[1]&1)*0x20000
      if c[0]==0xE1:
        if c[2]==0: f[r:r+0x20000]=b'\xff'*0x20000
        at=r+128*c[2]
      else: s.assertEqual(int.from_bytes(c[2:6],'big'),len(d)); at=r+0x100+(0xFF00 if c[1]&0x80 else 0)
      s.assertEqual(f[at:at+len(d)],b'\xff'*len(d)); f[at:at+len(d)]=d
    return bytes(f)
  def test_each_step_leaves_the_state_the_tool_expects(s):
    e=F.expect(s.stock,s.fork)
    for step,state in (('copy','stock, stock copy in region 1'),('fork','fork, stock copy in region 1'),('stock','stock, stock copy in region 1')): s.assertEqual(F.name(s.writes(step),s.stock,s.fork),state)
    s.assertEqual(len(set(e.values())),3)
  def test_activate_is_the_restart_that_keeps_slot_power(s): s.assertEqual(F.plan('activate',s.stock,s.fork),[(bytes([0xE8,0x50])+bytes(13),b'')])
class Tool(Base):
  def run_tool(s,step,consts,sha=None):
    with tempfile.TemporaryDirectory() as t:
      t=Path(t); (t/'b').write_bytes(s.stock); (t/'i.bin').write_bytes(s.fork); (t/'i.json').write_text(json.dumps(dict(sha256=sha or hashlib.sha256(s.fork).hexdigest(),constants=consts)))
      return subprocess.run([sys.executable,str(UT3G/'tools/ut3g_flash.py'),'/dev/none',str(t/'b'),str(t/'i.bin'),step],capture_output=True,text=True)
  def test_dry_run_sends_nothing(s):
    r=s.run_tool('fork',image.constants(s.stock)); s.assertEqual((r.returncode,r.stdout.splitlines()[-1]),(0,'dry run, nothing sent'),r.stderr)
  def test_image_for_another_dock_is_refused_but_the_way_back_is_not(s):
    other=dict(image.constants(s.stock),STOCK_CONFIG_SUM='0x100')
    for step in ('copy','fork','activate'): s.assertIn('another backup',s.run_tool(step,other).stderr)
    s.assertIn('.json',s.run_tool('fork',image.constants(s.stock),sha='0').stderr); s.assertEqual(s.run_tool('stock',other,sha='0').returncode,0)
class Dock:
  """the stock firmware's side of SG_IO: chip memory, the flash behind its controller, and the update commands.  "bad" breaks one"""
  def __init__(s,flash,bad=None):
    with tempfile.NamedTemporaryFile() as t:
      t.write(flash); t.flush()
      with mock.patch.dict(os.environ,UT3G_STOCK=t.name,UT3G_UPSTREAM='.'): import nor
    s.nor=nor.Nor(flash); s.xdata=bytearray(0x10000); s.sent=[]; s.bad=bad
  def program(s,at,d): assert s.nor.d[at:at+len(d)]==b'\xff'*len(d),hex(at); s.nor.d[at:at+len(d)]=d
  def ioctl(s,fd,request,h):
    c=ctypes.string_at(h.cmdp,h.cmd_len); d=ctypes.string_at(h.dxferp,h.dxfer_len) if h.dxfer_direction==-2 else b''; a=c[3]<<8|c[4]; r=(c[1]&1)*0x20000
    if c[0]==0xE4: assert h.dxfer_direction==-3 and h.dxfer_len==c[1]; ctypes.memmove(h.dxferp,bytes(s.xdata[a:a+c[1]]),c[1]); return
    if c[0]==0xE5:
      s.xdata[a]=c[1]
      if a==0xC8A9 and c[1]&1: s.nor.op(s); s.xdata[a]=0
      return
    s.sent.append(c[:3])
    if s.bad==c[:2]: h.status=2; return
    if c[0]==0xE1:
      assert len(d)==128
      if c[2]==0: s.nor.sr=0; s.nor.d[r:r+0x20000]=b'\xff'*0x20000
      s.program(r+128*c[2],d)
    elif c[0]==0xE3: assert int.from_bytes(c[2:6],'big')==len(d); s.program(r+0x100+(0xFF00 if c[1]&0x80 else 0),d)
    else: assert c[:2]==b'\xe8\x50'
class Write(Base):
  """the whole tool against the modeled dock"""
  def go(s,dock,step):
    real=open
    def fake(p,*a,**k): return io.StringIO('ASM246X') if str(p).startswith('/sys/class/scsi_generic/') else real(p,*a,**k)
    with tempfile.TemporaryDirectory() as t:
      t=Path(t); (t/'b').write_bytes(s.stock); (t/'i.bin').write_bytes(s.fork); (t/'i.json').write_text(json.dumps(dict(sha256=hashlib.sha256(s.fork).hexdigest(),constants=image.constants(s.stock)))); out=io.StringIO()
      with mock.patch('fcntl.ioctl',dock.ioctl),mock.patch('builtins.open',fake),mock.patch.object(sys,'argv',['x','/dev/null',str(t/'b'),str(t/'i.bin'),step,'--go']),contextlib.redirect_stdout(out):
        try: runpy.run_path(str(UT3G/'tools/ut3g_flash.py'),run_name='__main__'); end=None
        except (SystemExit,Exception) as e: end=e
    return out.getvalue(),end
  def new(s,**k): return Dock(s.stock[:0x20000]+b'\xff'*0x20000,**k)
  def test_the_steps_of_the_guide(s):
    d=s.new(); e=F.expect(s.stock,s.fork)
    for step,state in (('copy','stock, stock copy in region 1'),('fork','fork, stock copy in region 1')):
      out,end=s.go(d,step); s.assertIsNone(end,out); s.assertIn('after: '+state,out); s.assertTrue(out.endswith('status register 00 -> 1C\n'),out); s.assertEqual((bytes(d.nor.d),d.nor.sr),(e[state],0x1C))
    s.assertIn('fork, stock copy',s.go(d,'verify')[0]); s.assertIn('sent',s.go(d,'activate')[0]); s.assertEqual(d.sent[-1][:2],b'\xe8\x50')
    s.assertIsNone(s.go(d,'stock')[1]); s.assertEqual(bytes(d.nor.d),e['stock, stock copy in region 1'])
  def test_order_is_enforced(s):
    d=s.new(); s.assertIn('refused',str(s.go(d,'fork')[1])); s.assertIn('refused',str(s.go(d,'activate')[1])); s.assertEqual(d.sent,[])
  def test_a_failure_says_what_to_do(s):
    d=s.new(bad=b'\xe3\x51'); out,end=s.go(d,'copy'); s.assertIsInstance(end,OSError); s.assertIn('region 0 is untouched',out); s.assertEqual(d.nor.d[:0x20000],s.stock[:0x20000])
    d.bad=None; out,end=s.go(d,'copy'); s.assertIsNone(end,out); s.assertEqual(bytes(d.nor.d),F.expect(s.stock,s.fork)['stock, stock copy in region 1'])
    d=s.new(); s.go(d,'copy'); d.bad=b'\xe3\x50'; out,end=s.go(d,'fork'); s.assertIsInstance(end,OSError); s.assertIn('KEEP THE DOCK ON',out)
    d.bad=None; s.assertIsNone(s.go(d,'stock')[1]); s.assertEqual(d.nor.d[:0x20000],s.stock[:0x20000])
class Restore(unittest.TestCase):
  """ut3g_ctl.py restore against a dock that answers the status reads with the given values; None is a USB timeout"""
  def go(s,states,lost=False):
    real=open; clock=[0.0]; left=list(states); asked=[]
    def fake(p,*a,**k):
      v=dict(idVendor='3801',idProduct='0001',product='ut3g',speed='20000',busnum='2',devnum='3').get(Path(str(p)).name) if str(p).startswith('/sys/bus/usb') else None
      return real(p,*a,**k) if v is None else io.StringIO(v)
    def ioctl(fd,request,c):
      if c.rq==0xF6:
        asked.append((c.val,c.idx))
        if lost: raise OSError(110,'timed out')
        return 0
      if c.val!=0x5E00: ctypes.memset(c.data,0,c.len); return c.len
      v=left.pop(0) if len(left)>1 else left[0]
      if v is None: raise OSError(110,'timed out')
      ctypes.memmove(c.data,b'UT3G'+bytes([1,0,0,0,v])+bytes(19),28); return c.len
    out=io.StringIO(); exists=os.path.exists
    with mock.patch('glob.glob',lambda p: ['/sys/bus/usb/devices/2-1']),mock.patch('os.path.exists',lambda p: str(p).startswith('/sys/bus/usb') or exists(p)),mock.patch('builtins.open',fake),\
         mock.patch('os.open',lambda *a: 99),mock.patch('fcntl.ioctl',ioctl),mock.patch('time.time',lambda: clock[0]),mock.patch('time.sleep',lambda t: clock.__setitem__(0,clock[0]+t)),\
         mock.patch.object(sys,'argv',['x','restore']),contextlib.redirect_stdout(out):
      try: runpy.run_path(str(UT3G/'tools/ut3g_ctl.py'),run_name='__main__')
      except OSError: pass                               # the status line at the end, when the dock still does not answer
    s.assertEqual(asked,[(1,0x5046)]); return out.getvalue()
  def test_results(s):
    o=s.go([1,None,None,2]); s.assertIn('stock firmware is back in region 0, compared',o); s.assertEqual(o.count('busy after'),2)
    s.assertIn('FAILED 129',s.go([0x81])); s.assertIn('FAILED 130',s.go([None,0x82])); s.assertIn('did not take the request',s.go([0]))
  def test_a_lost_answer_to_the_request_is_not_the_end(s):
    o=s.go([None,1,2],lost=True); s.assertLess(o.index('KEEP IT ON'),o.index('no answer to the request')); s.assertIn('stock firmware is back in region 0, compared',o)
  def test_silence_after_idle_is_not_finished(s):
    o=s.go([0,None]); s.assertIn('NOT FINISHED',o); s.assertNotIn('did not take',o)
if __name__=='__main__': unittest.main()
