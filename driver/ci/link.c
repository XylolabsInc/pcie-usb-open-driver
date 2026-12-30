/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
/* A C program that needs every function of xbridge.h and brings its own transport. */
#include "xbridge.h"
#include <errno.h>
#include <stdio.h>
#include <string.h>

static int closed, fail_arm;

static int control(void *user, uint8_t type, uint8_t request, uint16_t value, uint16_t index, void *data, uint16_t size,
                   unsigned timeout)
{
    (void)user, (void)value, (void)index, (void)timeout;
    if (type == 0x40 && request == 0xf2)
        return fail_arm ? -EINVAL : 0;
    if (type != 0xc0 || request != 0xe4)
        return -EPIPE;
    memset(data, 0x5a, size);
    return size;
}
static int bulk(void *user, uint8_t endpoint, void *data, size_t size, size_t *actual, unsigned timeout)
{
    (void)user, (void)endpoint, (void)data, (void)size, (void)timeout;
    *actual = 0;
    return -ENODEV;
}
static int submit(void *user, uint8_t endpoint, void *data, size_t size, void **cookie, unsigned timeout)
{
    (void)user, (void)endpoint, (void)data, (void)size, (void)timeout;
    *cookie = &closed;
    return 0;
}
static int finish(void *user, void *cookie, size_t *actual, unsigned timeout)
{
    (void)user, (void)cookie, (void)actual, (void)timeout;
    return -ENODEV;
}
static void cancel(void *user, void *cookie)
{
    (void)user, (void)cookie;
}
static void close_it(void *user)
{
    (void)user;
    closed++;
}

typedef void (*function)(void);
static const function functions[] = {
    (function)xb_open_transport, (function)xb_usb_find,      (function)xb_usb_open,       (function)xb_close,
    (function)xb_product,        (function)xb_speed,         (function)xb_set_timeout,    (function)xb_xdata_read,
    (function)xb_xdata_write,    (function)xb_pcie_power,    (function)xb_tlp,            (function)xb_mem_read,
    (function)xb_mem_write,      (function)xb_cfg_read,      (function)xb_cfg_write,      (function)xb_pcie_route,
    (function)xb_pcie_find,      (function)xb_pcie_bars,     (function)xb_pcie_assign,    (function)xb_pcie_master,
    (function)xb_pcie_capability, (function)xb_sram_write,   (function)xb_sram_read_start, (function)xb_sram_read_finish,
    (function)xb_fence_wait,     (function)xb_dma_configure, (function)xb_dma_copy,
};

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "line %d: %s\n", __LINE__, #x); return 1; } } while (0)

int main(void)
{
    const xb_transport transport = {control, bulk, submit, finish, cancel, close_it};
    unsigned char data[600] = {0};
    void *read = NULL, *other = NULL;
    xb *b = NULL;
    for (size_t i = 0; i < sizeof functions / sizeof *functions; i++)
        CHECK(functions[i]);
    CHECK(xb_open_transport(NULL, NULL, 0, &b) == -EINVAL);
    CHECK(xb_open_transport(&transport, NULL, 0, &b) == 0);
    CHECK(xb_speed(b) == 0);
    CHECK(xb_xdata_read(b, 0, 0x1000, data, sizeof data) == 0);
    CHECK(data[0] == 0x5a && data[599] == 0x5a);
    CHECK(xb_xdata_read(b, 0, 0xffff, NULL, 0) == 0);
    CHECK(xb_xdata_read(b, 0, 0xfff0, data, (size_t)1 << 30) == -EINVAL);
    CHECK(xb_xdata_read(b, 0, 0, data, SIZE_MAX) == -EINVAL);
    CHECK(xb_mem_read(b, 0, NULL, 0) == 0);
    CHECK(xb_mem_read(b, UINT64_MAX - 3, data, (size_t)1 << 30) == -EINVAL);
    CHECK(xb_mem_read(b, 0, data, SIZE_MAX) == -EINVAL);
    CHECK(xb_mem_read(b, 1, data, (size_t)1 << 30) == -EINVAL);
    CHECK(xb_dma_copy(b, XB_D2H, 0, NULL, 0) == 0);
    CHECK(xb_dma_copy(b, XB_D2H, UINT64_MAX - 3, data, (size_t)1 << 30) == -EINVAL);
    CHECK(xb_dma_copy(b, XB_D2H, 0, data, SIZE_MAX) == -EINVAL);
    CHECK(xb_xdata_write(b, 0, 0x1000, data, 1) == -EPIPE);
    CHECK(xb_sram_write(b, 1, data, 512) == -EINVAL);
    CHECK(xb_sram_read_start(b, 0, data, 512, &read) == 0 && read);
    CHECK(xb_sram_read_start(b, 0, data, 512, &other) == -EBUSY && !other);
    other = read;
    CHECK(xb_sram_read_start(b, 0, data, 512, &read) == -EBUSY && read == other);
    CHECK(xb_sram_read_finish(b, data, 512) == -EINVAL);
    CHECK(xb_sram_read_finish(b, read, 512) == -ENODEV);
    CHECK(xb_sram_read_finish(b, read, 512) == -EINVAL);
    CHECK(xb_sram_write(b, 0, data, 512) == -EIO);
    CHECK(!closed);
    xb_close(b);
    CHECK(closed == 1);
    /* An error of the transport after the request has gone out is never one of the arguments. */
    CHECK(xb_open_transport(&transport, NULL, 0, &b) == 0);
    fail_arm = 1;
    CHECK(xb_sram_read_start(b, 0, data, 512, &read) == -EINVAL && !read);
    fail_arm = 0;
    CHECK(xb_sram_read_start(b, 0, data, 512, &read) == -EIO);
    xb_close(b);
    CHECK(closed == 2);
    puts("the C program works");
    return 0;
}
