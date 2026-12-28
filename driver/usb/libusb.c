/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#include "internal.h"
#ifdef XB_HAVE_LIBUSB
#include <libusb.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
struct usb_owner { libusb_context *ctx; libusb_device_handle *handle; int lock, claimed; };
struct usb_pending { struct libusb_transfer *transfer; int done; };
static int usb_error(int rc) {
    switch (rc) {
    case LIBUSB_ERROR_TIMEOUT: return -ETIMEDOUT;
    case LIBUSB_ERROR_NO_DEVICE: return -ENODEV;
    case LIBUSB_ERROR_BUSY: return -EBUSY;
    case LIBUSB_ERROR_ACCESS: return -EACCES;
    case LIBUSB_ERROR_NO_MEM: return -ENOMEM;
    case LIBUSB_ERROR_PIPE: return -EPIPE;
    case LIBUSB_ERROR_NOT_SUPPORTED: return -ENOTSUP;
    default: return -EIO;
    }
}
static void LIBUSB_CALL completed(struct libusb_transfer *t) {
    struct usb_pending *p=t->user_data; p->done=1;
}
static void drain(struct usb_owner *u, struct usb_pending *p) {
    /* Cancellation is asynchronous: the transfer and its buffer stay until the callback has run. */
    while (!p->done) {
        struct timeval tv={0,10000};
        (void)libusb_handle_events_timeout_completed(u->ctx,&tv,&p->done);
    }
}
static int finish_pending(struct usb_owner *u, struct usb_pending *p, size_t *actual, unsigned ms) {
    uint64_t deadline=xb_now()+ms; int rc=0;
    while (!p->done) {
        struct timeval tv={0,1000};
        int r=libusb_handle_events_timeout_completed(u->ctx,&tv,&p->done);
        if (p->done) break;
        if ((r && r!=LIBUSB_ERROR_INTERRUPTED) || xb_now()>=deadline) {
            rc=r?usb_error(r):-ETIMEDOUT;
            (void)libusb_cancel_transfer(p->transfer); drain(u,p);
            if (p->transfer->status==LIBUSB_TRANSFER_COMPLETED) rc=0; /* just before the cancel */
            break;
        }
    }
    *actual=(size_t)p->transfer->actual_length;
    if (!rc) switch (p->transfer->status) {
    case LIBUSB_TRANSFER_COMPLETED: break;
    case LIBUSB_TRANSFER_TIMED_OUT: rc=-ETIMEDOUT; break;
    case LIBUSB_TRANSFER_NO_DEVICE: rc=-ENODEV; break;
    case LIBUSB_TRANSFER_STALL: rc=-EPIPE; break;
    case LIBUSB_TRANSFER_CANCELLED: rc=-ECANCELED; break;
    default: rc=-EIO;
    }
    libusb_free_transfer(p->transfer); free(p);
    return rc;
}
static int control(void *ctx, uint8_t type, uint8_t req, uint16_t val, uint16_t idx, void *data, uint16_t n, unsigned ms) {
    struct usb_owner *u=ctx;
    /* Asynchronous like the bulk transfers, so that one thread handles all events. */
    uint8_t *buffer=malloc(LIBUSB_CONTROL_SETUP_SIZE+n);
    struct usb_pending *p=calloc(1,sizeof(*p));
    if (!buffer || !p) { free(buffer); free(p); return -ENOMEM; }
    p->transfer=libusb_alloc_transfer(0);
    if (!p->transfer) {free(buffer); free(p); return -ENOMEM;}
    libusb_fill_control_setup(buffer,type,req,val,idx,n);
    if (!(type&0x80) && n) memcpy(buffer+LIBUSB_CONTROL_SETUP_SIZE,data,n);
    libusb_fill_control_transfer(p->transfer,u->handle,buffer,completed,p,ms);
    int r=libusb_submit_transfer(p->transfer);
    size_t actual=0;
    if (r) {libusb_free_transfer(p->transfer);free(p);r=usb_error(r);}
    else r=finish_pending(u,p,&actual,ms);
    if (!r && (type&0x80) && actual<=n && actual) memcpy(data,buffer+LIBUSB_CONTROL_SETUP_SIZE,actual);
    free(buffer);
    return r?r:actual<=n?(int)actual:-EOVERFLOW;
}
static int submit(void *ctx, uint8_t ep, void *data, size_t n, void **out, unsigned ms) {
    struct usb_owner *u=ctx;
    (void)ms; /* The time runs from finish on, because the device may start much later. */
    if (n>INT_MAX) return -EOVERFLOW;
    struct usb_pending *p=calloc(1,sizeof(*p));
    if (!p) return -ENOMEM;
    p->transfer=libusb_alloc_transfer(0);
    if (!p->transfer) {free(p);return -ENOMEM;}
    libusb_fill_bulk_transfer(p->transfer,u->handle,ep,data,(int)n,completed,p,0);
    int r=libusb_submit_transfer(p->transfer);
    if (r) {libusb_free_transfer(p->transfer);free(p);return usb_error(r);}
    *out=p;
    return 0;
}
static int finish(void *ctx, void *cookie, size_t *actual, unsigned ms) {return finish_pending(ctx,cookie,actual,ms);}
static void cancel(void *ctx, void *cookie) {
    struct usb_pending *p=cookie;
    (void)libusb_cancel_transfer(p->transfer); drain(ctx,p);
    libusb_free_transfer(p->transfer);free(p);
}
static int bulk(void *ctx, uint8_t ep, void *data, size_t n, size_t *actual, unsigned ms) {
    void *cookie=NULL;
    int rc=submit(ctx,ep,data,n,&cookie,ms);
    return rc?rc:finish(ctx,cookie,actual,ms);
}
static void close_usb(void *ctx) {
    struct usb_owner *u=ctx;
    if (u->claimed) libusb_release_interface(u->handle,0);
    if (u->handle) libusb_close(u->handle);
    if (u->ctx) libusb_exit(u->ctx);
    if (u->lock>=0) close(u->lock);
    free(u);
}
int xb_usb_find(unsigned index, unsigned *bus, unsigned *address) {
    if (!bus || !address) return -EINVAL;
    libusb_context *ctx;
    libusb_device **list=NULL;
    int r=libusb_init(&ctx);
    if (r) return usb_error(r);
    ssize_t count=libusb_get_device_list(ctx,&list);
    r=count<0?usb_error((int)count):-ENODEV;
    for (ssize_t i=0;i<count;++i) {
        struct libusb_device_descriptor d;
        if (libusb_get_device_descriptor(list[i],&d) || d.idVendor!=0x3801 || d.idProduct!=1 || index--) continue;
        *bus=libusb_get_bus_number(list[i]); *address=libusb_get_device_address(list[i]);
        r=0;break;
    }
    if (list) libusb_free_device_list(list,1);
    libusb_exit(ctx);
    return r;
}
int xb_usb_open(unsigned bus, unsigned address, xb **out) {
    if (!out || bus>255 || !address || address>127) return -EINVAL;
    *out=NULL;
    struct usb_owner *u=calloc(1,sizeof(*u));
    if (!u) return -ENOMEM;
    u->lock=-1;
    xb *bridge=NULL;
    int r=libusb_init(&u->ctx);
    if (r) {free(u);return usb_error(r);}
    char lockfile[128];
    snprintf(lockfile,sizeof(lockfile),"/tmp/xbridge-%u-%u.lock",bus,address);
    /* O_CREAT only if it is missing: Linux refuses that flag to root for the file of another user in /tmp. */
    for (int i=0;i<2 && u->lock<0;++i) {
        u->lock=open(lockfile,O_RDWR|O_CLOEXEC|O_NOFOLLOW);
        if (u->lock<0 && errno==ENOENT) u->lock=open(lockfile,O_CREAT|O_EXCL|O_RDWR|O_CLOEXEC|O_NOFOLLOW,0600);
        if (u->lock<0 && errno!=EEXIST) break;
    }
    if (u->lock<0) {r=-errno;goto fail;}
    if (flock(u->lock,LOCK_EX|LOCK_NB)) {r=-EBUSY;goto fail;}
    libusb_device **list=NULL;
    ssize_t count=libusb_get_device_list(u->ctx,&list);
    if (count<0) {r=usb_error((int)count);goto fail;}
    char product[256]={0}; int speed=0;
    r=-ENODEV;
    for (ssize_t i=0;i<count;++i) {
        struct libusb_device_descriptor d;
        if (libusb_get_bus_number(list[i])!=bus || libusb_get_device_address(list[i])!=address) continue;
        int err=libusb_get_device_descriptor(list[i],&d);
        if (err) {r=usb_error(err);break;}
        if (d.idVendor!=0x3801 || d.idProduct!=1) {r=-ENODEV;break;}
        err=libusb_open(list[i],&u->handle);
        if (err) {r=usb_error(err);break;}
        err=libusb_get_string_descriptor_ascii(u->handle,d.iProduct,(uint8_t *)product,255);
        if (err<0) {r=usb_error(err);break;}
        if (err<=7 || strncmp(product,"custom ",7)) {r=-EPROTO;break;}
        speed=libusb_get_device_speed(list[i]);r=0;break;
    }
    libusb_free_device_list(list,1);
    if (r) goto fail;
    /* A program that ended inside a bulk transfer leaves the engine active (C450).  SET_CONFIGURATION would then reset
     * the PCIe bridge, so leave such a dock alone. */
    xb_transport io={control,bulk,submit,finish,cancel,close_usb};
    r=xb_open_transport(&io,u,speed<=LIBUSB_SPEED_HIGH,&bridge);
    if (r) goto fail;
    uint8_t active=0;
    r=xb_xdata_read(bridge,0,0xc450,&active,1);
    if (!r && active) r=-EIO;
    if (r) goto fail;
    int config=0;
    r=libusb_get_configuration(u->handle,&config);
    if (!r && config!=1) r=libusb_set_configuration(u->handle,1);
    if (!r) r=libusb_claim_interface(u->handle,0);
    if (r) {r=usb_error(r);goto fail;}
    u->claimed=1;
    /* The claim keeps other programs out, so a stream that is still armed belongs to a program that has ended. */
    r=xb_stream_cancel(bridge);
    if (r) goto fail;
    bridge->speed=speed;strcpy(bridge->product,product);
    *out=bridge;
    return 0;
fail:
    if (bridge) xb_close(bridge); else close_usb(u);
    return r;
}
#else
int xb_usb_find(unsigned index, unsigned *bus, unsigned *address) {
    (void)index;(void)bus;(void)address;return -ENOTSUP;
}
int xb_usb_open(unsigned bus, unsigned address, xb **out) {
    (void)bus;(void)address;if (out) *out=NULL;return -ENOTSUP;
}
#endif
