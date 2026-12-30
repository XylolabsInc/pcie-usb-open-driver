#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
"""build.py --out DIR --stock BACKUP: build the firmware for the UT3G that BACKUP was read from.

Downloads tinygrad/asm2464pd-firmware at a fixed commit and compiles board.c around it.  Needs git and SDCC 4.5.0;
SDCC=PREFIX uses a compiler unpacked under PREFIX instead of the installed one.  Nothing here talks to a dock.

DIR gets ut3g.bin and ut3g.json.  The image holds code of tinygrad's, which has no license: don't pass it on."""
import argparse,hashlib,json,os,shlex,shutil,subprocess,sys
from pathlib import Path
import image
HERE=Path(__file__).resolve().parent
URL='https://github.com/tinygrad/asm2464pd-firmware'
COMMIT='2315eb104397b43255059c4e80aba60ef21984b9'
COMPILER='4.5.0 #15242'
sha=lambda b: hashlib.sha256(b).hexdigest()
def run(cmd,cwd,**k):
  r=subprocess.run(cmd,cwd=cwd,capture_output=True,text=True,**k)
  if r.returncode: sys.exit('%s\n%s%s'%(shlex.join(map(str,cmd)),r.stdout,r.stderr))
  return r.stdout
def fetch(tree,commit):
  """handmade/ (source) and emulate/ (their 8051 core, for the simulation) of one commit; not the vendor image in that tree"""
  if (tree/'.git').exists() and run(['git','rev-parse','HEAD'],tree).strip()==commit: return
  tree.mkdir(parents=True,exist_ok=True); run(['git','init','-q'],tree); run(['git','sparse-checkout','set','--no-cone','/handmade/','/emulate/'],tree)
  run(['git','fetch','-q','--depth','1','--filter=blob:none',URL,commit],tree); run(['git','-c','remote.o.url='+URL,'-c','remote.o.promisor=true','checkout','-q','--detach',commit],tree)
def compiler():
  p=os.environ.get('SDCC'); env=dict(os.environ)
  if p: env['PATH']=p+'/usr/bin:'+env['PATH']; env['SDCC_HOME']=p+'/usr'
  try: v=subprocess.run(['sdcc','-v'],capture_output=True,text=True,env=env).stdout
  except FileNotFoundError: sys.exit('sdcc not found: Debian 13 and Ubuntu 26.04 have version 4.5.0 as package "sdcc"')
  if COMPILER not in v: sys.exit('this is not SDCC %s:\n%s'%(COMPILER,v))
  return env
def compile(work,env):
  """the upstream Makefile's commands; it is not used because it takes the version from git"""
  flags=shlex.split('-mmcs51 --model-small --opt-code-speed --allow-unsafe-read --std-c99 -Isrc --no-xinit-opt -DBOARD_UT3G')
  (work/'build/obj').mkdir(parents=True,exist_ok=True)
  run(['sdas8051','-l','-o','-s','src/crt0.s'],work,env=env)
  for x in('rel','lst','sym'): os.replace(work/('src/crt0.'+x),work/('build/obj/crt0.'+x))
  run(['sdcc',*flags,'-c','src/board.c','-o','build/obj/main.rel'],work,env=env)
  run(['sdcc',*flags,*shlex.split('--code-loc 0x0000 --code-size 0x4000 --xram-loc 0x0000 --xram-size 0x10000 --iram-size 0x100'),'build/obj/crt0.rel','build/obj/main.rel','-o','build/firmware.ihx'],work,env=env)
  mem={}
  for l in open(work/'build/firmware.ihx'):
    b=bytes.fromhex(l[1:].strip()); assert sum(b)&255==0
    if b[3]==0:
      for i,x in enumerate(b[4:4+b[0]]): mem[(b[1]<<8|b[2])+i]=x
  return bytes(mem.get(i,0) for i in range(max(mem)+1))
def firmware(work,src,version,consts,env):
  """board.c around the unchanged upstream files; the reset vector is turned to our first instructions"""
  shutil.rmtree(work,ignore_errors=True); shutil.copytree(src,work/'src')
  (work/'src/ut3g_dock.h').write_text('#define GIT_VERSION "ut3g %s"\n'%version+''.join('#define %s %s\n'%x for x in consts.items()))
  shutil.copy(HERE/'board.c',work/'src/board.c'); b=bytearray(compile(work,env))
  first=bytes.fromhex('75A80075D000759300020000'); at=b.find(first); assert b[0]==2 and at>0 and b.count(first)==1
  b[at+10:at+12]=b[1:3]; b[1:3]=at.to_bytes(2,'big'); assert len(b)<=0x4000; return image.wrap(bytes(b))
def main():
  p=argparse.ArgumentParser(description=__doc__,formatter_class=argparse.RawDescriptionHelpFormatter); p.add_argument('--out',type=Path,required=True); p.add_argument('--stock',type=Path,required=True); a=p.parse_args()
  out=a.out.resolve(); assert HERE.parents[1] not in (out,*out.parents),'--out has to be outside the repository'
  try: consts=image.constants(a.stock.read_bytes())
  except image.Bad as e: sys.exit('the backup is not usable: %s'%e)
  env=compiler(); fetch(out/'upstream',COMMIT)
  version=sha(json.dumps([(HERE/'board.c').read_text(),consts]).encode())[:8]
  img=firmware(out/'work',out/'upstream/handmade/src',version,consts,env); (out/'ut3g.bin').write_bytes(img)
  (out/'ut3g.json').write_text(json.dumps(dict(sha256=sha(img),version=version,upstream=COMMIT,constants=consts),indent=1)+'\n')
  print(out/'ut3g.bin',len(img),'bytes, sha256',sha(img))
if __name__=='__main__': main()
