/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#include "internal.h"
int xb_f2(xb *b, int in, unsigned offset, size_t n) {
    /* wValue: sectors and direction.  wIndex: first slot and number of slots. */
    if ((offset%XB_SLOT) || !n || n%XB_SECTOR || offset>=XB_SRAM_SIZE || n>XB_SRAM_SIZE-offset) return -EINVAL;
    unsigned slots=(unsigned)((n+XB_SLOT-1)/XB_SLOT);
    return xb_control(b,0x40,0xf2,(uint16_t)(n/XB_SECTOR)|(in?0x8000:0),
                      (uint16_t)((offset/XB_SLOT)|(slots<<8)),NULL,0);
}
/* A failed transfer can stay armed in the dock, so this session takes no other. */
static int failed(xb *b, int rc) {
    b->poisoned=1;
    return rc;
}
int xb_sram_read_start(xb *b, unsigned offset, void *data, size_t n, void **cookie) {
    if (!b || !data || !cookie || n>XB_HALF) return -EINVAL;
    *cookie=NULL;
    xb_lock(b);
    if (b->poisoned) return xb_unlock(b,-EIO);
    int rc=xb_f2(b,1,offset,n);
    if (rc==-EINVAL) return xb_unlock(b,rc);
    if (!rc) rc=b->io.submit(b->user,0x81,data,n,cookie,b->timeout);
    if (rc) rc=failed(b,rc);
    return xb_unlock(b,rc);
}
int xb_sram_read_finish(xb *b, void *cookie, size_t n) {
    if (!b || !cookie) return -EINVAL;
    xb_lock(b);
    size_t actual=0;
    int rc=b->io.finish(b->user,cookie,&actual,b->timeout);
    if (!rc && actual!=n) rc=-EIO;
    if (rc) rc=failed(b,rc);
    return xb_unlock(b,rc);
}
int xb_sram_write(xb *b, unsigned offset, const void *data, size_t n) {
    if (!b || !data || !n || n%XB_SECTOR || n>XB_HALF || offset%XB_SLOT || offset>=XB_SRAM_SIZE || n>XB_SRAM_SIZE-offset) return -EINVAL;
    xb_lock(b);
    if (b->poisoned) return xb_unlock(b,-EIO);
    int rc=xb_f2(b,0,offset,n);
    if (!rc) rc=xb_bulk(b,2,(void *)data,n);
    if (rc) rc=failed(b,rc);
    return xb_unlock(b,rc);
}
int xb_fence_wait(xb *b, uint32_t expected, unsigned ms) {
    if (!b || !ms || ms>60000) return -EINVAL;
    xb_lock(b);
    uint64_t deadline=xb_now()+ms;
    unsigned saved=b->timeout;
    int rc=0;
    for (;;) {
        uint64_t now=xb_now();
        if (now>=deadline) {rc=-ETIMEDOUT;break;}
        b->timeout=(unsigned)(deadline-now)<saved?(unsigned)(deadline-now):saved;
        uint8_t p[4]; rc=xb_xdata_read(b,0,0xa800,p,4);
        if (rc || xb_le32(p)==expected) break;
        xb_pause();
    }
    b->timeout=saved;
    return xb_unlock(b,rc);
}
int xb_dma_copy(xb *b, enum xb_direction dir, uint64_t device, void *host, size_t n) {
    if (!b || (dir!=XB_H2D && dir!=XB_D2H) || (!host && n) || n>UINT64_MAX-device) return -EINVAL;
    if (!n) return 0;
    xb_lock(b);
    if (b->poisoned) return xb_unlock(b,-EIO);
    if (!b->configured) return xb_unlock(b,-ENXIO);
    uint64_t scratch=b->dma.scratch_device;
    if (device<scratch+XB_SECTOR && scratch<device+n) return xb_unlock(b,-EINVAL);
    /* The last sector of each half stays free.  The eDMA moves exactly n bytes; only the USB transfer is padded. */
    const size_t payload=XB_HALF-XB_SECTOR;
    uint8_t *stage=calloc(2,XB_HALF);
    if (!stage) return xb_unlock(b,-ENOMEM);
    int rc=0, active=0;
    unsigned half=0;
    for (size_t off=0;off<n && !rc;) {
        size_t size=n-off<payload?n-off:payload;
        size_t wire=(size+XB_SECTOR-1)&~(size_t)(XB_SECTOR-1);
        unsigned slot=half*XB_HALF;
        uint8_t *buffer=stage+slot;
        if (dir==XB_H2D) {
            memset(buffer,0,wire);memcpy(buffer,(uint8_t *)host+off,size);
            /* Fill the other half while the device still reads this one. */
            rc=xb_sram_write(b,slot,buffer,wire);
            if (!rc && active) rc=xb_dma_wait(b,1);
            if (!rc) rc=xb_dma_start(b,1,XB_SRAM_BASE+slot,device+off,(uint32_t)size,0);
            active=!rc;
        } else {
            uint8_t list[72]={0}, trigger[16]={0};
            unsigned trigger_size=b->dma.trigger==XB_TRIGGER_DWORD?4:16;
            uint64_t trigger_target=XB_CQ_BASE+(trigger_size==4?12:0);
            if (trigger_size==16) trigger[14]=1; /* NVMe status phase bit */
            xb_put32(list,1);xb_put32(list+4,(uint32_t)size);
            xb_put64(list+8,device+off);xb_put64(list+16,XB_SRAM_BASE+slot);
            xb_put32(list+24,1);xb_put32(list+28,trigger_size);
            xb_put64(list+32,scratch);xb_put64(list+40,trigger_target);
            /* Data, then trigger; the third descriptor has the other cycle bit and ends the list.  No interrupts. */
            rc=xb_mem_write(b,b->dma.lists_bar+(scratch-b->dma.lists_device),trigger,16);
            if (!rc) rc=xb_mem_write(b,b->dma.lists_bar,list,sizeof(list));
            if (!rc) rc=xb_f2(b,1,slot,wire);
            void *cookie=NULL;
            if (!rc) rc=b->io.submit(b->user,0x81,buffer,wire,&cookie,b->timeout);
            /* The USB read has to wait before the device starts. */
            if (!rc) rc=xb_dma_start(b,0,b->dma.lists_device,0,0,1);
            if (rc && cookie) b->io.cancel(b->user,cookie);
            if (!rc) {
                size_t actual=0;
                rc=b->io.finish(b->user,cookie,&actual,b->timeout);
                if (!rc && actual!=wire) rc=-EIO;
            }
            if (!rc) rc=xb_dma_wait(b,0);
            if (!rc) memcpy((uint8_t *)host+off,buffer,size);
        }
        half^=1;off+=size;
    }
    if (!rc && active) rc=xb_dma_wait(b,1);
    if (rc) {
        /* The channel may still run after the stop, so nothing is reused before a new open. */
        (void)xb_reg_write(b,b->dma.registers+(dir==XB_H2D?0x30:0x10),0x80000000|b->dma.channel);
        if (!b->poisoned) rc=failed(b,rc);
    }
    free(stage);
    return xb_unlock(b,rc);
}
