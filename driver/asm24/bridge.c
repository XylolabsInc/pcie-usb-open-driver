/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#include "internal.h"

int xb_open_transport(const xb_transport *io, void *user, int usb2, xb **out) {
    if (!out || !io || !io->control || !io->bulk || !io->submit || !io->finish || !io->cancel) return -EINVAL;
    *out = NULL;
    xb *b = calloc(1, sizeof(*b));
    if (!b) return -ENOMEM;
    pthread_mutexattr_t a;
    pthread_mutexattr_init(&a);
    pthread_mutexattr_settype(&a, PTHREAD_MUTEX_RECURSIVE);
    int rc = pthread_mutex_init(&b->mutex, &a);
    pthread_mutexattr_destroy(&a);
    if (rc) { free(b); return -rc; }
    b->io = *io; b->user = user; b->usb2 = !!usb2; b->timeout = 1000;
    strcpy(b->product, "injected transport");
    *out = b;
    return 0;
}
void xb_close(xb *b) {
    if (!b) return;
    if (b->io.close) b->io.close(b->user);
    pthread_mutex_destroy(&b->mutex);
    free(b);
}
const char *xb_product(const xb *b) { return b ? b->product : ""; }
int xb_speed(const xb *b) { return b ? b->speed : 0; }
int xb_set_timeout(xb *b, unsigned ms) {
    if (!b || !ms || ms > 60000) return -EINVAL;
    xb_lock(b); b->timeout = ms; return xb_unlock(b, 0);
}
int xb_control(xb *b, uint8_t type, uint8_t req, uint16_t value, uint16_t index, void *data, uint16_t n) {
    int rc = b->io.control(b->user, type, req, value, index, data, n, b->timeout);
    return rc < 0 ? rc : rc == n ? 0 : -EIO;
}
int xb_bulk(xb *b, uint8_t ep, void *data, size_t n) {
    size_t actual = 0;
    int rc = b->io.bulk(b->user, ep, data, n, &actual, b->timeout);
    return rc ? rc : actual == n ? 0 : -EIO;
}
int xb_xdata_read(xb *b, uint8_t bank, uint16_t addr, void *dst, size_t n) {
    if (!b || (!dst && n) || n > 0x10000u-addr) return -EINVAL;
    xb_lock(b);
    /* One control transfer carries at most 64 bytes on USB 2 and 512 on USB 3. */
    size_t cap = b->usb2 ? 64 : 512;
    int rc = 0;
    for (size_t off=0; off<n && !rc; off+=cap) {
        size_t k = n-off < cap ? n-off : cap;
        rc = xb_control(b, 0xc0, 0xe4, (uint16_t)(addr+off), (uint16_t)bank<<8, (uint8_t *)dst+off, (uint16_t)k);
    }
    return xb_unlock(b, rc);
}
int xb_xdata_write(xb *b, uint8_t bank, uint16_t addr, const void *src, size_t n) {
    if (!b || (!src && n) || n > 0x10000u-addr) return -EINVAL;
    xb_lock(b);
    int rc = 0;
    /* One byte per request, in wIndex; there is no data stage. */
    for (size_t i=0; i<n && !rc; ++i)
        rc = xb_control(b, 0x40, 0xe5, (uint16_t)(addr+i), ((uint16_t)bank<<8)|((const uint8_t *)src)[i], NULL, 0);
    return xb_unlock(b, rc);
}
int xb_pcie_power(xb *b, int on, int allow_reset) {
    if (!b) return -EINVAL;
    if (!allow_reset) return -EPERM;
    xb_lock(b);
    /* Without a card the firmware answers only after two seconds. */
    unsigned saved = b->timeout;
    if (saved < 10000) b->timeout = 10000;
    int rc = xb_control(b, 0x40, 0xf3, !!on, 0, NULL, 0);
    b->timeout = saved;
    /* The device has lost its setup either way. */
    b->configured = 0;
    if (!b->poisoned) b->poisoned = 2;
    return xb_unlock(b, rc);
}
static int f0(xb *b, uint8_t type, uint8_t be, unsigned mode, uint64_t addr, uint32_t value) {
    uint8_t p[12]; xb_put64(p, addr); xb_put32(p+8, value);
    return xb_control(b, 0x40, 0xf0, (uint16_t)type|((uint16_t)be<<8), (uint16_t)mode, p, 12);
}
int xb_tlp(xb *b, uint8_t type, uint64_t addr, uint32_t *value, unsigned n) {
    if (!b || !value || !n || n>4 || (addr&3)+n>4) return -EINVAL;
    if (type!=0x20 && type!=0x60 && type!=4 && type!=5 && type!=0x44 && type!=0x45) return -EINVAL;
    xb_lock(b);
    unsigned shift = (unsigned)(addr&3)*8;
    int write = !!(type&0x40);
    int rc = f0(b, type, (uint8_t)(((1u<<n)-1)<<(addr&3)), 0, addr&~UINT64_C(3), write ? *value<<shift : 0);
    /* Memory writes are posted and have no completion. */
    if (!rc && type!=0x60) {
        uint8_t p[8];
        rc = xb_control(b, 0xc0, 0xf0, 0, 0, p, 8);
        if (!rc && p[7]) rc = p[7]==255 ? -ETIMEDOUT : -EIO;
        /* Completion status: 2 is "retry", from a device that is still starting. */
        if (!rc && (p[4]&0xe0)) rc = p[4]>>5==2 ? -EAGAIN : -EPROTO;
        if (!rc && !write) *value = (xb_le32(p)>>shift) & (UINT32_MAX>>(32-n*8));
    }
    return xb_unlock(b, rc);
}
/* A stream of no words: the firmware forgets an unfinished one and sends nothing to the device. */
int xb_stream_cancel(xb *b) { return f0(b, 0x60, 15, 1, 0, 0); }
static int memory(xb *b, uint64_t addr, void *data, size_t n, int write) {
    if (!b || (!data && n) || (addr&3) || (n&3) || n>UINT64_MAX-addr) return -EINVAL;
    xb_lock(b);
    /* A failed bulk transfer can still be armed on the endpoint that streams use too. */
    if (b->poisoned==1) return xb_unlock(b, -EIO);
    int rc = 0;
    /* wIndex 1 streams writes, 2 reads; the count is in dwords. */
    for (size_t off=0; off<n && !rc;) {
        size_t k = n-off < 0x40000 ? n-off : 0x40000;
        rc = f0(b, write ? 0x60 : 0x20, 15, write ? 1 : 2, addr+off, (uint32_t)(k/4));
        if (!rc) rc = xb_bulk(b, write ? 2 : 0x81, (uint8_t *)data+off, k);
        off += k;
    }
    /* Otherwise the next bulk write could go to the old address. */
    if (rc) { (void)xb_stream_cancel(b); b->poisoned = 1; }
    return xb_unlock(b, rc);
}
int xb_mem_read(xb *b, uint64_t a, void *p, size_t n) { return memory(b, a, p, n, 0); }
int xb_mem_write(xb *b, uint64_t a, const void *p, size_t n) { return memory(b, a, (void *)p, n, 1); }
int xb_reg_write(xb *b, uint64_t a, uint32_t v) { return xb_tlp(b, 0x60, a, &v, 4); }
int xb_reg_read(xb *b, uint64_t a, uint32_t *v) { return xb_tlp(b, 0x20, a, v, 4); }
