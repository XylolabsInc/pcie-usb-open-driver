/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#include "internal.h"
/* DesignWare eDMA, version 0, unrolled register map; Linux has it in drivers/dma/dw-edma. */
int xb_dma_configure(xb *b, const xb_dma_config *c) {
    if (!b || !c || c->channel>=4 || c->trigger>XB_TRIGGER_NVME_PHASE || c->trigger<0 ||
        (c->registers&3) || (c->lists_bar&3) || (c->lists_device&3) || (c->scratch_device&15) ||
        c->register_bytes<0xa00 || c->registers>UINT64_MAX-c->register_bytes || c->lists_bytes<80+XB_SECTOR ||
        c->lists_bar>UINT64_MAX-c->lists_bytes || c->lists_device>UINT64_MAX-c->lists_bytes ||
        c->scratch_device<c->lists_device+72 || c->scratch_device-c->lists_device>c->lists_bytes-XB_SECTOR) return -EINVAL;
    xb_lock(b);
    if (b->poisoned) return xb_unlock(b,-EIO);
    b->dma=*c;b->configured=0;
    const unsigned offsets[]={0x54,0xa8,0x58,0xac,0x128+4*c->channel,0x168+4*c->channel,0xc,0x2c};
    const uint32_t values[]={0x00ff00ff,0x00ff00ff,0x00ff00ff,0x00ff00ff,1,1,1,1};
    int rc=0;
    for (unsigned i=0;i<8 && !rc;++i) rc=xb_reg_write(b,c->registers+offsets[i],values[i]);
    if (!rc) b->configured=1;
    else b->poisoned=1;
    return xb_unlock(b,rc);
}
int xb_dma_start(xb *b, int read, uint64_t source, uint64_t dest, uint32_t length, int list) {
    unsigned off=(read?0x300:0x200)+b->dma.channel*0x200;
    uint8_t p[36]={0};
    if (list) {xb_put32(p,0x300);xb_put64(p+28,source);}
    else {xb_put32(p+8,length);xb_put64(p+12,source);xb_put64(p+20,dest);}
    int rc=xb_mem_write(b,b->dma.registers+off,p,sizeof(p));
    if (!rc) rc=xb_reg_write(b,b->dma.registers+(read?0x30:0x10),b->dma.channel);
    return rc;
}
int xb_dma_wait(xb *b, int read) {
    uint64_t deadline=xb_now()+b->timeout;
    unsigned saved=b->timeout;
    int rc=0;
    for (;;) {
        uint64_t now=xb_now();
        if (now>=deadline) {rc=-ETIMEDOUT;break;}
        /* Each request may use what is left of the time. */
        b->timeout=(unsigned)(deadline-now)<saved?(unsigned)(deadline-now):saved;
        uint8_t p[12];
        rc=xb_mem_read(b,b->dma.registers+(read?0x300:0x200)+b->dma.channel*0x200,p,12);
        if (rc) break;
        uint32_t ctrl=xb_le32(p), left=xb_le32(p+8), state=(ctrl>>5)&3;
        if (ctrl==UINT32_MAX || left==UINT32_MAX) {rc=-ENODEV;break;}
        if (state==2) {rc=-EIO;break;}
        if (state==3 && !left) break;
        xb_pause();
    }
    b->timeout=saved;
    return rc;
}
