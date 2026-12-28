/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#include "internal.h"
static int cfg(xb *b, unsigned bus, unsigned dev, unsigned fn, unsigned reg, unsigned n, uint32_t *v, int write) {
    if (bus>255 || dev>31 || fn>7 || reg>4095 || n>4096-reg) return -EINVAL;
    uint64_t addr = (uint64_t)bus<<24 | (uint64_t)dev<<19 | (uint64_t)fn<<16 | reg;
    return xb_tlp(b, (uint8_t)((write ? 0x44 : 4) | !!bus), addr, v, n);
}
int xb_cfg_read(xb *b, unsigned bus, unsigned dev, unsigned fn, unsigned reg, unsigned n, uint32_t *v) {
    return cfg(b,bus,dev,fn,reg,n,v,0);
}
int xb_cfg_write(xb *b, unsigned bus, unsigned dev, unsigned fn, unsigned reg, unsigned n, uint32_t v) {
    return cfg(b,bus,dev,fn,reg,n,&v,1);
}
enum { MAX_BUS=4 };
int xb_pcie_route(xb *b, unsigned endpoint) {
    if (!b || !endpoint || endpoint>MAX_BUS) return -EINVAL;
    xb_lock(b);
    int rc=0;
    /* Every bridge passes on the windows XB_MMIO_BASE and XB_PREFETCH_BASE. */
    for (unsigned i=0; i<endpoint && !rc; ++i) {
        /* An endpoint here means a wrong bus number: the writes below would hit its BARs. */
        uint32_t header=0;
        rc=xb_cfg_read(b,i,0,0,0x0e,1,&header);
        if (!rc && (header&0x7f)!=1) rc=-ENODEV;
        const unsigned regs[] = {0x18,0x20,0x24,0x28,0x2c,4};
        const uint32_t vals[] = {(i+1)<<8|endpoint<<16,0xfff01000,0xfff10001,8,15,6};
        for (unsigned j=0; j<6 && !rc; ++j) rc=xb_cfg_write(b,i,0,0,regs[j],j==5?2:4,vals[j]);
    }
    return xb_unlock(b,rc);
}
/* A device may answer "retry" for up to a second after its reset. */
static int identify(xb *b, unsigned bus, uint32_t *id) {
    uint64_t end=xb_now()+1000;
    int rc;
    while ((rc=xb_cfg_read(b,bus,0,0,0,4,id))==-EAGAIN && xb_now()<end) xb_pause();
    return rc;
}
int xb_pcie_find(xb *b, unsigned *endpoint) {
    if (!b || !endpoint) return -EINVAL;
    xb_lock(b);
    uint32_t id=0, header=0, numbers[MAX_BUS];
    int rc=0;
    for (unsigned bus=0; !rc; ++bus) {
        rc=identify(b,bus,&id);
        /* Unsupported request: the bridge above has nothing behind it. */
        if (rc==-EPROTO || (!rc && (!id || id==UINT32_MAX))) rc=-ENODEV;
        if (!rc) rc=xb_cfg_read(b,bus,0,0,0x0e,1,&header);
        if (rc) break;
        if (!(header&0x7f) && bus) {
            rc=xb_pcie_route(b,bus);
            if (!rc) *endpoint=bus;
            break;
        }
        if ((header&0x7f)!=1 || bus==MAX_BUS) { rc=-ENODEV; break; }
        rc=xb_cfg_read(b,bus,0,0,0x18,4,&numbers[bus]);
        /* Every bridge down to here has to pass requests for the next bus on. */
        for (unsigned i=0; i<=bus && !rc; ++i) {
            if (((numbers[i]>>8)&255)==i+1 && ((numbers[i]>>16)&255)>bus) continue;
            numbers[i]=(numbers[i]&0xff000000u)|(uint32_t)MAX_BUS<<16|(i+1)<<8;
            rc=xb_cfg_write(b,i,0,0,0x18,4,numbers[i]);
        }
    }
    return xb_unlock(b,rc);
}
int xb_pcie_bars(xb *b, unsigned bus, xb_bar bars[6]) {
    if (!b || !bars) return -EINVAL;
    xb_lock(b);
    uint32_t saved[6], command=0;
    int rc=xb_cfg_read(b,bus,0,0,4,2,&command), restore=0;
    for (unsigned i=0; i<6 && !rc; ++i) rc=xb_cfg_read(b,bus,0,0,0x10+4*i,4,&saved[i]);
    if (rc) return xb_unlock(b,rc);
    memset(bars,0,6*sizeof(*bars));
    rc=xb_cfg_write(b,bus,0,0,4,2,command&~7u);
    for (unsigned i=0; i<6 && !rc; ++i) {
        int io=saved[i]&1, wide=!io && (saved[i]&6)==4;
        uint32_t low=io?3:15;
        bars[i].index=i; bars[i].flags=saved[i]&low;
        if (wide && i==5) { rc=-EPROTO; break; }
        uint32_t lo=0,hi=0;
        rc=xb_cfg_write(b,bus,0,0,0x10+4*i,4,UINT32_MAX);
        if (!rc && wide) rc=xb_cfg_write(b,bus,0,0,0x14+4*i,4,UINT32_MAX);
        if (!rc) rc=xb_cfg_read(b,bus,0,0,0x10+4*i,4,&lo);
        if (!rc && wide) rc=xb_cfg_read(b,bus,0,0,0x14+4*i,4,&hi);
        if (rc) break;
        uint64_t mask=(uint64_t)hi<<32|(lo&~low);
        if (io && mask) mask|=0xffff0000u; /* a device may decode 16 bits only */
        uint64_t limit=wide?UINT64_MAX:UINT32_MAX;
        uint64_t size=(~mask+1)&limit;
        if (mask && size && !(size&(size-1))) {
            bars[i].size=size;
            bars[i].address=(uint64_t)(wide?saved[i+1]:0)<<32|(saved[i]&~low);
        } else if (mask) { rc=-EPROTO; break; }
        if (wide) ++i;
    }
    /* Always restore all words, including the upper half of 64-bit BARs. */
    for (unsigned i=0; i<6; ++i) {
        int r=xb_cfg_write(b,bus,0,0,0x10+4*i,4,saved[i]);
        if (r && !restore) restore=r;
    }
    /* With a BAR that was not restored the device must not decode. */
    int r=xb_cfg_write(b,bus,0,0,4,2,restore?command&~7u:command);
    if (r && !restore) restore=r;
    return xb_unlock(b,rc?rc:restore);
}
int xb_pcie_assign(xb *b, unsigned bus, xb_bar bars[6], uint64_t memory, uint64_t prefetch) {
    if (!b || !bars) return -EINVAL;
    xb_lock(b);
    uint32_t cmd;
    int rc=xb_cfg_read(b,bus,0,0,4,2,&cmd);
    if (!rc) rc=xb_cfg_write(b,bus,0,0,4,2,cmd&~7u);
    for (unsigned i=0; i<6 && !rc; ++i) {
        if (!bars[i].size || (bars[i].flags&1)) continue;
        int wide=(bars[i].flags&6)==4, high=wide && (bars[i].flags&8);
        uint64_t size=bars[i].size, *next=high?&prefetch:&memory;
        uint64_t end=high?XB_PREFETCH_END:XB_MMIO_END;
        if ((size&(size-1)) || *next>UINT64_MAX-(size-1)) {rc=-ERANGE; break;}
        uint64_t base=(*next+size-1)&~(size-1);
        if (base>end || size>end-base) { rc=-ERANGE; break; }
        rc=xb_cfg_write(b,bus,0,0,0x10+4*i,4,(uint32_t)base|bars[i].flags);
        if (!rc && wide) rc=xb_cfg_write(b,bus,0,0,0x14+4*i,4,(uint32_t)(base>>32));
        bars[i].address=base; *next=base+size;
        if (wide) ++i;
    }
    /* After an error the device decodes nothing until a new assignment. */
    if (!rc) rc=xb_cfg_write(b,bus,0,0,4,2,(cmd&~5u)|2u);
    return xb_unlock(b,rc);
}
int xb_pcie_master(xb *b, unsigned bus, int on) {
    if (!b) return -EINVAL;
    xb_lock(b);
    uint32_t cmd;
    int rc=xb_cfg_read(b,bus,0,0,4,2,&cmd);
    if (!rc) rc=xb_cfg_write(b,bus,0,0,4,2,on?cmd|4u:cmd&~4u);
    return xb_unlock(b,rc);
}
int xb_pcie_capability(xb *b, unsigned bus, unsigned id, int ext, unsigned *out) {
    if (!b || !out) return -EINVAL;
    xb_lock(b);
    uint8_t seen[1024]={0}; uint32_t v=0; unsigned p=0x100;
    int rc=0;
    if (!ext) {
        rc=xb_cfg_read(b,bus,0,0,6,2,&v);
        if (!rc && !(v&16)) { *out=0; return xb_unlock(b,-ENOENT); }
        if (!rc) rc=xb_cfg_read(b,bus,0,0,0x34,1,&v);
        p=v&252;
    }
    while (!rc && p) {
        if (p<(ext?0x100u:0x40u) || seen[p/4]) {rc=-EPROTO; break;}
        seen[p/4]=1;
        rc=xb_cfg_read(b,bus,0,0,p,4,&v);
        if (rc || !v || v==UINT32_MAX) break;
        if ((v&(ext?65535u:255u))==id) { *out=p; return xb_unlock(b,0); }
        p=ext?(v>>20)&4092:(v>>8)&252;
    }
    *out=0;
    return xb_unlock(b,rc?rc:-ENOENT);
}
