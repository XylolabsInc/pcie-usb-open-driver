/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#ifndef XB_INTERNAL_H
#define XB_INTERNAL_H
#define _POSIX_C_SOURCE 200809L
#include "xbridge.h"
#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
struct xb {
    xb_transport io;
    void *user;
    pthread_mutex_t mutex;
    unsigned timeout;
    int usb2, speed, configured;
    int poisoned; /* no more bulk transfers: 1 after an error, 2 after slot power, which still allows streams */
    char product[256];
    xb_dma_config dma;
};
static inline uint32_t xb_le32(const void *p) {
    const uint8_t *b = p;
    return (uint32_t)b[0] | (uint32_t)b[1]<<8 | (uint32_t)b[2]<<16 | (uint32_t)b[3]<<24;
}
static inline void xb_put32(void *p, uint32_t v) {
    uint8_t *b = p;
    for (unsigned i=0; i<4; ++i) b[i] = (uint8_t)(v >> (8*i));
}
static inline void xb_put64(void *p, uint64_t v) {
    xb_put32(p, (uint32_t)v); xb_put32((uint8_t *)p+4, (uint32_t)(v>>32));
}
static inline uint64_t xb_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec*1000 + (uint64_t)t.tv_nsec/1000000;
}
static inline void xb_pause(void) { struct timespec t = {0, 100000}; nanosleep(&t, NULL); }
static inline void xb_lock(xb *b) { pthread_mutex_lock(&b->mutex); }
static inline int xb_unlock(xb *b, int rc) { pthread_mutex_unlock(&b->mutex); return rc; }
int xb_control(xb *, uint8_t, uint8_t, uint16_t, uint16_t, void *, uint16_t);
int xb_bulk(xb *, uint8_t, void *, size_t);
int xb_stream_cancel(xb *);
int xb_f2(xb *, int in, unsigned offset, size_t length);
int xb_reg_write(xb *, uint64_t, uint32_t);
int xb_reg_read(xb *, uint64_t, uint32_t *);
int xb_dma_start(xb *, int read, uint64_t source, uint64_t destination, uint32_t length, int list);
int xb_dma_wait(xb *, int read);
#endif
