/* SPDX-License-Identifier: GPL-2.0-only */
/* Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. */
#ifndef XBRIDGE_H
#define XBRIDGE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define XB_SRAM_BASE UINT64_C(0x200000)
#define XB_SRAM_SIZE 0x80000u
#define XB_HALF 0x40000u
#define XB_SLOT 0x4000u
#define XB_SECTOR 512u
#define XB_SYS_BASE UINT64_C(0x820000)
#define XB_CQ_BASE UINT64_C(0x822000)
typedef struct xb xb;

/* Functions return 0 or a negative errno.  In a transport, control returns the number of bytes and bulk fills in actual.
 * A cookie from submit belongs to the transport until finish or cancel, and cancel returns only when the transfer is over. */
typedef struct {
    int (*control)(void *, uint8_t, uint8_t, uint16_t, uint16_t, void *, uint16_t, unsigned);
    int (*bulk)(void *, uint8_t, void *, size_t, size_t *, unsigned);
    int (*submit)(void *, uint8_t, void *, size_t, void **, unsigned);
    int (*finish)(void *, void *, size_t *, unsigned);
    void (*cancel)(void *, void *);
    void (*close)(void *);
} xb_transport;

/* For the software model and for other USB stacks.  The callbacks have to outlive the xb. */
int xb_open_transport(const xb_transport *, void *user, int usb2, xb **out);
/* Opens the dock at a USB bus and address if it runs the open firmware (3801:0001).  Does not reset or power the slot. */
int xb_usb_find(unsigned index, unsigned *bus, unsigned *address); /* the docks one by one, then -ENODEV */
int xb_usb_open(unsigned bus, unsigned address, xb **out);
void xb_close(xb *);
const char *xb_product(const xb *);
int xb_speed(const xb *); /* libusb speed enum, 0 for injected transport */
int xb_set_timeout(xb *, unsigned milliseconds);
int xb_xdata_read(xb *, uint8_t bank, uint16_t address, void *, size_t);
int xb_xdata_write(xb *, uint8_t bank, uint16_t address, const void *, size_t);
/* Slot power and PERST#.  Resets the device, so allow_reset has to be nonzero.  Open a new session for bulk transfers
 * after it. */
int xb_pcie_power(xb *, int on, int allow_reset);
/* One packet: type 4/5 and 0x44/0x45 read and write config space, 0x20 and 0x60 memory.  Reads and config writes wait for
 * the answer: -EPROTO if the device refuses, -EAGAIN if it is still starting.  Memory writes have no answer. */
int xb_tlp(xb *, uint8_t type, uint64_t address, uint32_t *value, unsigned size);
/* Streams of 4-byte packets.  An address that never answers can hang the dock: try xb_tlp on it first.  After an error
 * of a stream or bulk transfer the session refuses both.  Reads need their size once more in host memory. */
int xb_mem_read(xb *, uint64_t address, void *, size_t);
int xb_mem_write(xb *, uint64_t address, const void *, size_t);
int xb_cfg_read(xb *, unsigned bus, unsigned dev, unsigned fn, unsigned reg, unsigned size, uint32_t *);
int xb_cfg_write(xb *, unsigned bus, unsigned dev, unsigned fn, unsigned reg, unsigned size, uint32_t);
/* The windows xb_pcie_route opens in the bridges, and where xb_pcie_assign may put BARs. */
#define XB_MMIO_BASE UINT64_C(0x10000000)
#define XB_MMIO_END UINT64_C(0x100000000)
#define XB_PREFETCH_BASE UINT64_C(0x800000000)
#define XB_PREFETCH_END UINT64_C(0x1000000000)
/* flags are the low bits of the register: 1 I/O, 4 64-bit, 8 prefetchable.  size 0: no BAR here. */
typedef struct { uint64_t address, size; uint32_t flags; unsigned index; } xb_bar;
int xb_pcie_route(xb *, unsigned endpoint_bus);
/* Find the device: walk down from bus 0 over device 0 of each bus, number bridges that have no number yet, and
 * route to the first function that is not a bridge. 2 for a card in the slot of a UT3G, 4 behind one more PCIe switch.
 * At most four bridges.  -ENODEV: nothing answers there. A dock that is routed already is only read before the route. */
int xb_pcie_find(xb *, unsigned *endpoint_bus);
/* Size the BARs of function 0.  Turns decoding and bus mastering off for a moment and restores all registers.  If a BAR
 * can't be restored, they stay off. */
int xb_pcie_bars(xb *, unsigned bus, xb_bar bars[6]);
/* Give the memory BARs addresses from memory and prefetch upward and turn memory decoding on, bus mastering off.
 * I/O BARs get no address: the dock's bridges pass no I/O cycles on.  After an error, bars is as before. */
int xb_pcie_assign(xb *, unsigned bus, xb_bar bars[6], uint64_t memory, uint64_t prefetch);
/* Let the device send its own reads and writes.  All it can reach is the memory of the dock, not that of the host. */
int xb_pcie_master(xb *, unsigned bus, int on);
int xb_pcie_capability(xb *, unsigned bus, unsigned id, int extended, unsigned *offset);

/* The dock's 512 KiB buffer.  The device sees it at XB_SRAM_BASE, the host fills and empties it with bulk transfers. */
enum xb_direction { XB_H2D = 0, XB_D2H = 1 };
enum xb_trigger { XB_TRIGGER_DWORD = 0, XB_TRIGGER_NVME_PHASE = 1 };
/* offset is a multiple of XB_SLOT, the size a multiple of XB_SECTOR and at most XB_HALF.  One transfer at a time. */
int xb_sram_write(xb *, unsigned offset, const void *, size_t);
/* A bulk read has two parts: start arms it, then the device fills the buffer and writes a zero word to XB_CQ_BASE + 12,
 * which sends the data to the host, and finish collects it.  The time limit runs from finish on.  Every start needs its
 * finish, also after an error of the device; until then every other bulk transfer and every xb_mem_read gets -EBUSY, and
 * xb_mem_write is only for the registers that start the device.  A cookie is good for one finish, a second one gets
 * -EINVAL.
 * After a failed bulk transfer the session returns -EIO for every other one. */
/* Reads go through the first half of the buffer only: offset + size is at most XB_HALF. */
int xb_sram_read_start(xb *, unsigned offset, void *, size_t, void **cookie);
int xb_sram_read_finish(xb *, void *cookie, size_t);
/* Wait until the word at XB_SYS_BASE + 0x800, which the device writes, is expected. */
int xb_fence_wait(xb *, uint32_t expected, unsigned milliseconds);
/* A DesignWare eDMA inside the device (unrolled register map), as many accelerators and SoCs have one. */
typedef struct {
    uint64_t registers;       /* PCIe address of the eDMA registers */
    uint64_t register_bytes;  /* size of that register window, at least 0xa00 */
    uint64_t lists_bar;       /* PCIe address of a window into device memory, for the descriptor list */
    uint64_t lists_device;    /* the same place as the device sees it */
    uint64_t lists_bytes;     /* size of the window; the list takes its first 72 bytes */
    uint64_t scratch_device;  /* 512 bytes in the window behind the list, reserved for the trigger */
    enum xb_trigger trigger;
    unsigned channel;
} xb_dma_config;
int xb_dma_configure(xb *, const xb_dma_config *);
/* Copy between host memory and device memory through the buffer.  Needs xb_pcie_master. */
int xb_dma_copy(xb *, enum xb_direction, uint64_t device, void *host, size_t);

#ifdef __cplusplus
}
#endif
#endif
