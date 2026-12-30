// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
/* Firmware for the ADT-Link UT3G around tinygrad's asm2464pd-firmware ("upstream").  build.py downloads that and compiles
 * this file, which includes upstream's main.c as it is.  The macros in front of the #include send the calls and registers
 * we need to our own functions behind it.  This version has only run in the simulation. */
#include "ut3g_dock.h"          /* from build.py: GIT_VERSION and what the backup of this dock says about its stock firmware */
#include "types.h"
#include "registers.h"
#include "flash.h"

/* 1. Parts the UT3G does not have.  Their headers stay out, and the calls end here. */
#define __GPIO_H__
#define __I2C_H__
#define gpio_set(n, mode)
#define gpio_read(n)            1       /* no fault */
#define led_set_rgb(r, g, b)
#define GPIO_BOB_FLT_N          0
#define ina231_read_u16(r, p)   (*(p) = 0)
#define INA231_SHUNT_UOHM       1
#define flash_read_otp(p)       0       /* no serial number in OTP, and the opcodes are not in the P25D datasheet */

/* 2. Functions of main.c that need another body.  The definition has the argument "void", a call has none, so that
 *    pasting the argument to a name tells them apart: the definition gets a new name, the calls come to us. */
#define pcie_power_off(a)               OFF_##a
#define OFF_void                        upstream_power_off(void)
#define OFF_                            ut3g_off()
#define pcie_power_on(a)                ON_##a
#define ON_void                         upstream_power_on(void)
#define ON_                             ut3g_on()
#define pcie_apply_x2_rxphy_tuning(a)   TUNE_##a
#define TUNE_void                       upstream_rxphy_tuning(void)
#define TUNE_                           ut3g_tune()
#define usb_rxpll_calibrate(a)          RXPLL_##a
#define RXPLL_void                      upstream_rxpll_calibrate(void)
#define RXPLL_                          ut3g_rxpll()
#define main                            upstream_main
static void ut3g_off(void);
static void ut3g_on(void);
static void ut3g_tune(void);
static void ut3g_rxpll(void);
#define i2c_init                        ut3g_irqs               /* called right after the interrupts go on */
#define ina231_init                     ut3g_loop               /* called last: our main loop */
static void ut3g_irqs(void);
static void ut3g_loop(void);

/* 3. Registers whose use tells us something: a setup packet, and the timer of sleep(). */
static uint8_t ut3g_setup(void);
static volatile __xdata uint8_t *ut3g_timer(void);
static volatile __xdata uint8_t *ut3g_timer_start(void);
#undef REG_USB_SETUP_BMREQ
#define REG_USB_SETUP_BMREQ             ut3g_setup()
#undef REG_TIMER0_CSR
#define REG_TIMER0_CSR                  (*ut3g_timer())
#undef REG_TIMER0_DIV
#define REG_TIMER0_DIV                  (*ut3g_timer_start())

#include "main.c"
#undef main

#define X(a)                    XDATA_REG8V(a)
#define PERST                   X(0xB480)       /* bit 0: asserted */
#define LTSSM                   X(0xB450)       /* 78 = L0 */
#define TRAIN                   X(0xE764)       /* bits 2, 3: training engine on */
#define FORCE                   0x5046          /* wIndex of 0xF3 and 0xF6 */
#define DEADMAN_S               180

/* Flash, in pages of 128 bytes */
#define STOCK_COPY              0x400U          /* 0x20000 */
#define PROVEN_PG               0x3E0U          /* 0x1F000: erased = not proven; goes with the erase of a new write */
#define STOCK_TAIL_PG           ((4 + STOCK_LEN) / 128)
#define STOCK_TAIL_OFS          ((4 + STOCK_LEN) % 128)
#define STOCK_PAGES             (2 + (4 + STOCK_LEN + 6 + 127) / 128)

/* Readable by the host with 0xE4 */
typedef struct {
  uint8_t magic[4];             /* "UT3G" */
  uint8_t boots;                /* CPU starts since the last power-up */
  uint8_t releases;             /* PERST# deassertions since the last power-up */
  uint8_t refused;              /* 0xF3 requests not carried out */
  uint8_t proven;               /* flash byte at PROVEN_ADDR */
  uint8_t restore;              /* 0 idle, 1 running, 2 done, 0x80 + n failed at step n */
  uint8_t ltssm;                /* LTSSM after the last release or retrain */
  uint16_t ticks;               /* 100 ms ticks spent waiting for a host */
  uint8_t snap[16];             /* registers as the boot ROM left them, see ut3g_boot() */
} ut3g_t;
static __xdata __at(0x5E00) volatile ut3g_t ut3g;
static __xdata __at(0x5E80) uint8_t page[128];
static __xdata __at(0x5F00) uint8_t page2[128];

static volatile uint8_t usb_seen;       /* a host has configured the device */
static volatile uint8_t ut3g_req;       /* 1: restore the stock firmware, 2: mark as proven */
static uint8_t warm;                    /* this is a restart of the CPU with the link engine on */

/* Runs before the C start code: build.py points the reset vector here and fills in the jump. */
void ut3g_reset(void) __naked {
  __asm
    mov     0xA8, #0x00                 ; IE
    mov     0xD0, #0x00                 ; PSW
    mov     0x93, #0x00                 ; DPX
    ljmp    0x0000                      ; to be the start code
  __endasm;
}

/*=== The timer of sleep(), bounded: a timer that never fires must not keep us from the rescue ===*/

static __xdata uint32_t timer_turns;
static __xdata uint8_t timer_over;
static volatile __xdata uint8_t *ut3g_timer_start(void) { timer_turns = 0; return &X(0xCC10); }
static volatile __xdata uint8_t *ut3g_timer(void) {
  if (++timer_turns < 0x100000UL) return &X(0xCC11);    /* the longest sleep is 100 ms, ten turns per us */
  timer_turns = 0;
  timer_over = 0x02;
  return &timer_over;
}

/*=== Slot power and PERST# ===*/

typedef struct { uint16_t reg; uint8_t keep, set; } step_t;     /* keep 0: plain write; reg 1: wait 100 ms */
#define PHY_BANK                0x6025
static __code const step_t power_on[] = {
  {0xC65B, 0xFF, 0x28}, {0xC65C, 0xFF, 0x04}, {0xC62D, 0xE0, 0x07},     /* outputs on; GPIO 13 */
  {0xC656, 0xFF, 0x20}, {0xC657, 0xFF, 0x04}, {0, 0, 0}};               /* the two slot supplies */
static __code const step_t train_off[] = {{0xE764, 0, 0x00}, {0xC659, 0xFE, 0x00}, {0, 0, 0}};
static __code const step_t power_off[] = {{0xC656, 0xDF, 0x00}, {0xC657, 0xFB, 0x00}, {0, 0, 0}};
static __code const step_t train[] = {
  {0xB403, 0, 0x01}, {0xB430, 0xFE, 0x00}, {PHY_BANK, 0xFF, 0x80}, {0xCA81, 0, 0x0E}, {0xCA06, 0, 0x21}, {1, 0, 0},
  {0xB431, 0, 0x0C}, {0xE764, 0, 0x1C}, {0xC659, 0xFF, 0x01},           /* two lanes; start; the lanes last */
  {0xB298, 0xFF, 0x10}, {0, 0, 0}};
static void steps(__code const step_t *s) {
  for (; s->reg; s++) {
    if (s->reg == 1) { sleep(100); continue; }
    if (s->reg == PHY_BANK) DPX = 1;
    X(s->reg) = s->keep ? (X(s->reg) & s->keep) | s->set : s->set;
    DPX = 0;
  }
}

static void ut3g_training_start(void) { steps(train_off); steps(train); }

static void ut3g_wait_link(void) {
  uint8_t stable = 0, i;
  for (i = 0; i < 20 && stable < 3; i++) {
    sleep(100);
    if (LTSSM == 0x78) stable++; else stable = 0;
  }
  ut3g.ltssm = LTSSM;
}

/* 0xF3: 0 = off, 1 = on, 2 = train again with PERST# and power left alone */
static void ut3g_pcie(void) {
  uint8_t op = X(0x9106), forced = X(0x9109) == (FORCE >> 8) && X(0x9108) == (FORCE & 0xFF);
  if (op == 2) {
    if (ut3g.releases) { ut3g_training_start(); ut3g_wait_link(); }
    else ut3g.refused++;
    return;
  }
  if (op > 2 || (!forced && (op == 0 || ut3g.releases))) { ut3g.refused++; return; }
  PERST = 1;
  if (op == 0) { steps(train_off); steps(power_off); return; }
  steps(power_on);
  ut3g_training_start();
  sleep(100);                                  /* reference clock before the edge */
  if (ut3g.releases != 0xFF) ut3g.releases++;
  PERST = 0;
  ut3g_wait_link();
}

/* Upstream calls off and on in main(), with the interrupts still off, and in the handler of 0xF3 */
static void ut3g_read_proven(void);
static void ut3g_tune(void) { if (!warm) upstream_rxphy_tuning(); }
static void ut3g_on(void) { if (IE) ut3g_pcie(); }
static void ut3g_off(void) {
  if (IE) { ut3g_pcie(); return; }
  ut3g_read_proven();
  if (!warm) { steps(power_on); ut3g_training_start(); }        /* PERST# stays asserted until the host asks */
}
static void ut3g_rxpll(void) {
  if (!warm || LTSSM != 0x78) return;
  X(0xCA81) = 0x0E; X(0xCA06) = 0x21;
  upstream_rxpll_calibrate();
}

/* Every setup packet passes here, some twice: again in their status stage */
static uint8_t ut3g_setup(void) {
  uint8_t type = X(0x9104), rq = X(0x9105), v = X(0x9106);
  if ((type & 0x60) || rq == 9 || rq == 11) usb_seen = 1;      /* macOS sends no SET_CONFIGURATION */
  if (type == 0x40 && rq == 0xF6 && X(0x9109) == (FORCE >> 8) && X(0x9108) == (FORCE & 0xFF) && (v == 1 || v == 2)) ut3g_req = v;
  return type;
}

/* First call of main().  Returns 1 on a CPU restart (REG_CPU_RESET) with the training engine still on: the link is left
 * alone.  The counters stay as long as the memory does, so a restart never allows a second release. */
static uint8_t ut3g_boot(void) {
  static __code const char id[4] = {'U', 'T', '3', 'G'};
  uint8_t i, known = 1;
  for (i = 0; i < 4; i++) if (ut3g.magic[i] != id[i]) known = 0;
  usb_seen = ut3g_req = 0;
  ut3g.ticks = 0;
  ut3g.restore = 0;                            /* the memory can outlive a new write of the flash */
  if (known) {
    ut3g.boots++;
    if ((TRAIN & 0x0C) == 0x0C) return 1;
  }

  i = PERST;                     /* what the boot ROM left, before the first write */
  if (!known || !ut3g.releases) PERST = 1;       /* after a release: hands off */
  ut3g.snap[0]  = i;
  ut3g.snap[1]  = X(0xC656);
  ut3g.snap[2]  = X(0xC657);
  ut3g.snap[3]  = X(0xC659);
  ut3g.snap[4]  = X(0xC65B);
  ut3g.snap[5]  = X(0xC65C);
  ut3g.snap[6]  = TRAIN;
  ut3g.snap[7]  = X(0xE765);
  ut3g.snap[8]  = LTSSM;
  ut3g.snap[9]  = X(0xC62D);
  ut3g.snap[10] = X(0xCA81);
  ut3g.snap[11] = X(0xCA06);
  ut3g.snap[12] = X(0xC624);
  ut3g.snap[13] = X(0xC625);
  ut3g.snap[14] = X(0xC65A);
  ut3g.snap[15] = X(0xB431);
  if (known) return 0;
  ut3g.boots = 1;
  ut3g.releases = ut3g.refused = ut3g.ltssm = 0;
  for (i = 0; i < 4; i++) ut3g.magic[i] = id[i];
  return 0;
}

/*=== Flash, in pages of 128 bytes ===*/

static __xdata uint8_t nor_n, nor_mode;        /* length and direction (1 = write) of the next command */
static __xdata uint8_t nor_try, nor_sum, nor_ok;
static __xdata uint16_t nor_t, nor_pg;

static void nor_cmd(uint8_t cmd, uint16_t pg) {
  static __code const uint8_t reg[] = {0xAD, 0xAE, 0xAF, 0xAA, 0xAC, 0xA1, 0xA2, 0xAB, 0xA3, 0xA4};
  uint8_t v[10], i;
  v[0] = nor_mode; v[1] = v[2] = v[8] = 0;
  v[3] = cmd;
  v[4] = (cmd == 0x01 || cmd == 0x05 || cmd == 0x06) ? 4 : 7;   /* without or with an address */
  v[5] = (pg & 1) ? 0x80 : 0; v[6] = (pg >> 1) & 0xFF; v[7] = pg >> 9;
  v[9] = nor_n;
  for (i = 0; i < 10; i++) X(0xC800 | reg[i]) = v[i];
  X(0xC8A9) = 1;
  flash_poll_busy();
  for (i = 0; i < 4; i++) X(0xC8AD) = 0;
}

static uint8_t nor_status(void) {
  nor_mode = 0; nor_n = 1; nor_cmd(0x05, 0);
  nor_cmd(0x05, 0);                            /* the buffer can lag behind the busy flag */
  return FLASH_BUF[0];
}

static uint8_t nor_wait(void) {
  for (nor_t = 0; nor_t < 5000; nor_t++) {
    if (!(nor_status() & 0x01)) return 1;
    sleep(1);
  }
  return 0;
}

static void nor_wren(void) { nor_mode = 0; nor_n = 0; nor_cmd(0x06, 0); }

static void nor_protect(uint8_t on) {
  uint8_t sr = nor_status() & 0x60;
  if (on) sr |= 0x1C;
  nor_wren();
  FLASH_BUF[0] = sr;
  nor_mode = 1; nor_n = 1; nor_cmd(0x01, 0);
  nor_wait();
}

/* 128 bytes into page[].  The buffer can lag behind the busy flag and still hold the page before, which is also in
 * page[]: the first read never counts, then two in a row have to agree. */
static uint8_t nor_read_page(uint16_t pg) {
  uint8_t i, v, same;
  for (nor_try = 0; nor_try < 8; nor_try++) {
    nor_mode = 0; nor_n = 128; nor_cmd(0x03, pg);
    same = 1;
    for (i = 0; i < 128; i++) {
      v = FLASH_BUF[i];
      if (page[i] != v) { page[i] = v; same = 0; }
    }
    if (same && nor_try) return 1;
  }
  return 0;
}

/* Writes page[].  nor_same() and stock_ok() check the result: the buffer still holds the data here. */
static uint8_t nor_write_page(uint16_t pg) {
  uint8_t i;
  nor_wren();
  for (i = 0; i < 128; i++) FLASH_BUF[i] = page[i];
  nor_mode = 1; nor_n = 128; nor_cmd(0x02, pg);
  return nor_wait();
}

/* A page of the region at 0 and its copy are equal */
static uint8_t nor_same(uint16_t pg) {
  uint8_t i;
  if (!nor_read_page(pg)) return 0;
  for (i = 0; i < 128; i++) page2[i] = page[i];
  if (!nor_read_page(STOCK_COPY + pg)) return 0;
  for (i = 0; i < 128; i++) if (page2[i] != page[i]) return 0;
  return 1;
}

/* The two config pages at pg and the stock image behind them: length, 0xA5, additive checksum, CRC32 as stored */
static uint8_t stock_ok(uint16_t pg) {
  static __code const uint8_t crc[4] = STOCK_CRC;
  uint8_t i, n = 128;
  nor_sum = 0;
  for (nor_pg = pg; nor_pg < pg + 2; nor_pg++) {
    if (!nor_read_page(nor_pg)) return 0;
    for (i = 0; i < 128; i++) nor_sum += page[i];
  }
  if (nor_sum != STOCK_CONFIG_SUM) return 0;
  nor_sum = 0;
  if (!nor_read_page(nor_pg)) return 0;
  if (page[0] != (STOCK_LEN & 0xFF) || page[1] != ((STOCK_LEN >> 8) & 0xFF) || page[2] != (STOCK_LEN >> 16) || page[3]) return 0;
  i = 4;
  for (;;) {
    if (nor_pg == pg + 2 + STOCK_TAIL_PG) n = STOCK_TAIL_OFS;
    for (; i < n; i++) nor_sum += page[i];
    if (n != 128) {
      for (i = 0; i < 4; i++) if (page[n + 2 + i] != crc[i]) return 0;
      return page[n] == 0xA5 && page[n + 1] == STOCK_SUM && nor_sum == STOCK_SUM;
    }
    nor_pg++;
    if (!nor_read_page(nor_pg)) return 0;
    i = 0;
  }
}

static uint8_t ut3g_is_stock(void) {
  if (!stock_ok(0)) return 0;
  for (nor_pg = 0; nor_pg < STOCK_PAGES; nor_pg++) if (!nor_same(nor_pg)) return 0;
  return 1;
}

static uint8_t nor_copy(uint16_t pg) { return nor_read_page(STOCK_COPY + pg) && nor_write_page(pg); }

static void ut3g_restore(void) {
  uint8_t tries;
  ut3g.restore = 1;
  if (!stock_ok(STOCK_COPY)) { ut3g.restore = 0x81; return; }          /* nothing erased yet */
  if (ut3g_is_stock()) { ut3g.restore = 2; return; }                   /* no second erase if the restart did not take */
  for (tries = 0; tries < 3; tries++) {
    nor_protect(0);
    nor_wren(); nor_cmd(0xD8, 0); nor_wait();
    nor_wren(); nor_cmd(0xD8, 0x200); nor_wait();
    nor_ok = 1;
    for (nor_pg = 0; nor_pg < STOCK_PAGES && nor_ok; nor_pg++) if (nor_pg != 2) nor_ok = nor_copy(nor_pg);
    if (nor_ok) nor_ok = nor_copy(2);          /* the page with the length last: no half image looks whole */
    if (nor_ok && ut3g_is_stock()) { nor_protect(1); ut3g.restore = 2; return; }
  }
  ut3g.restore = 0x82;
}

/* Proven only if the whole mark reads back: a flash that does not answer must not disarm the rescue */
static void ut3g_read_proven(void) {
  uint8_t i;
  ut3g.proven = 0xFF;
  if (!nor_read_page(PROVEN_PG)) return;
  for (i = 0; i < 128; i++) if (page[i] != (uint8_t)(i ^ 0x5A)) return;
  ut3g.proven = 0;
}

static void ut3g_mark_proven(void) {
  uint8_t i;
  nor_protect(0);
  for (i = 0; i < 128; i++) page[i] = i ^ 0x5A;
  nor_write_page(PROVEN_PG);
  nor_protect(1);
  ut3g_read_proven();
}

/* Main loop: flash work with interrupts off, and the wait for a first host */
static void ut3g_poll(void) {
  uint8_t req = ut3g_req, deadman = 0;
  if (!req && !usb_seen && ut3g.proven && (ut3g.restore == 0 || ut3g.restore == 0x82)) {
    sleep(100);
    if (!usb_seen && ++ut3g.ticks >= DEADMAN_S * 10) { req = deadman = 1; ut3g.ticks = 0; }
  }
  if (!req) return;
  IE = IE_EX0;
  if (deadman && usb_seen) { IE = IE_EA | IE_EX0; return; }             /* a host came at the last moment */
  if (req == 1) ut3g_restore(); else if (ut3g.proven) ut3g_mark_proven();
  ut3g_req = 0;
  if (deadman && ut3g.restore == 2) {
    X(0xCA06) &= 0xFE;                          /* as the stock firmware does before its own restart after an update */
    X(0xCC31) = 1;
  }
  IE = IE_EA | IE_EX0;
}

/* no timer 0: it has no handler, and here the main loop sleeps.  No int1: its handler only prints and clears nothing */
static void ut3g_irqs(void) { IE = IE_EA | IE_EX0; }
static void ut3g_loop(void) {
  for (;;) {
    if (run_req == 1) run_program();
    ut3g_poll();
  }
}

void main(void) { warm = ut3g_boot(); upstream_main(); }        /* PERST# first */
