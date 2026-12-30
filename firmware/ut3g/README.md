<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# Firmware for the ADT-Link UT3G

> [!WARNING]
> **If writing the flash fails, only an SPI flash programmer brings the dock back.** Have one with a clip at hand before
> you start.

With this firmware the dock shows up as `3801:0001` on a plain USB 3 port, and the [driver](../../driver/README.md)
reaches the PCIe card in its slot. This page takes you from the stock firmware to the first link and back.

The firmware is built around [tinygrad/asm2464pd-firmware](https://github.com/tinygrad/asm2464pd-firmware). Most of
what we know about the chip's registers comes from tinygrad's work; thank you. tinygrad's repository has no license, so none of its
code is here: `build.py` downloads it at a fixed commit and compiles [board.c](board.c), our part, around it.

What our part adds for the UT3G:

- slot power and link training for this board
- a copy of the stock firmware in the second half of the flash, and code that writes it back
- the card stays in reset until you ask for the link, and is released once per dock start

## What has run where

On 30 December 2026 we wrote this version to one UT3G and used a PCIe accelerator through it: the link came up, and the
card moved data in both directions. Each step below says how far it has been tried:

| | |
| --- | --- |
| **[on the dock]** | done on that UT3G |
| **[simulated]** | done on a software model of the chip, its flash and the link |
| **[not tried]** | follows from the code or from general practice |

Both ways back to the stock firmware have only been simulated, apart from one likely case under
[the three-minute rule](#the-three-minute-rule). Nobody has tried the SPI programmer.

## 1. What you need

| | |
| --- | --- |
| Dock | ADT-Link UT3G with stock firmware. Ours had version `26 04 10 00 00 00` |
| Power | an ATX supply on the dock's 24-pin connector |
| Cable | USB-C to USB-C for data, to a USB 3 port. Thunderbolt and USB4 aren't needed |
| PC | Linux with root access. The tools here use Linux interfaces |
| Software | Python 3.12 or newer, git and SDCC 4.5.0; for the driver Rust 1.89 or newer from [rustup.rs](https://rustup.rs) and a C compiler |
| Rescue | an SPI flash programmer with a clip. The flash is a 256 KiB Puya chip with the ID `85 40 12` |

On Debian 13:

```sh
sudo apt install build-essential git python3 sdcc usbutils
```

Leave the slot empty until step 7. If your card has its own power supply, keeping that off is enough. Put a card in or take
it out only with the dock switched off.

Set these once per terminal and run every command from the root of this repository:

```sh
umask 077
W=$HOME/ut3g; mkdir -p "$W"
T=firmware/ut3g/tools
flash() { sudo python3 $T/ut3g_flash.py "$G" "$W/backup1.bin" "$W/fw/ut3g.bin" "$@"; }
```

## 2. Back up the flash

This step only reads. **[on the dock]**

```sh
lsusb -d 2065:2463
sudo modprobe sg
grep -l ASM246X /sys/class/scsi_generic/*/device/model
```

The last command prints a path with `sgN` in it. That is the dock; below it is `/dev/sg2`. If it prints more than one,
unplug the others, because another ASM246X enclosure looks the same.

```sh
G=/dev/sg2
sudo python3 $T/stock_read.py $G id
sudo python3 $T/stock_read.py $G dump 0x40000 "$W/backup1.bin"
sudo python3 $T/stock_read.py $G dump 0x40000 "$W/backup2.bin"
sudo chown "$USER" "$W"/backup?.bin
cmp "$W/backup1.bin" "$W/backup2.bin" && python3 firmware/ut3g/image.py "$W/backup1.bin"
```

Expect `RDID 854012` and `SR 1c`, and no output from `cmp`. `image.py` checks the lengths and checksums in the backup. **Stop
if it prints `NOT USABLE` or if the chip ID differs.**

Copy the backup to a second machine. It is the vendor's code and holds your dock's serial number, so keep it to yourself.

## 3. Build

```sh
python3 firmware/ut3g/build.py --out "$W/fw" --stock "$W/backup1.bin"
```

**[on the dock]** This writes `ut3g.bin` and `ut3g.json`. The image fits your dock only: its rescue code knows the checksums of
your backup, and the flash tool refuses it for any other. Don't pass the image on, because tinygrad's code is in it.

You can run the [simulation](#simulation) on it before you go on.

## 4. Copy the stock firmware to the second half

The dock boots from the first 128 KiB of its flash. The second 128 KiB are empty on a new dock and take the copy that the
rescue restores from.

```sh
flash verify         # has to answer "stock, region 1 blank"
flash copy           # prints the plan, sends nothing
flash copy --go
```

**[on the dock]** The tool reads everything back twice and compares. The end has to be:

```text
after: stock, stock copy in region 1 ... SR 00
status register 00 -> 1C
```

If it fails, the dock still boots its stock firmware. Run `flash copy --go` again.

## 5. Write the firmware

**This step can brick the dock.** For about a second, between the erase and the last write, there is no firmware it could
start from. Check first:

- step 4 ended with `status register 00 -> 1C`
- the dock and the PC have stable power, nobody touches the cable, and the PC won't go to sleep
- no other program uses the dock
- the slot is empty, or the card's own supply is off

```sh
flash fork           # prints the plan, sends nothing
flash fork --go
flash verify         # has to answer "fork, stock copy in region 1" and "SR 1C"
```

**[on the dock]** The tool says `fork` for the open firmware. It refuses to start unless the second half holds a compared
copy.

If `flash fork --go` prints `refused`, it has sent nothing and the dock is as before. Look under
[Troubleshooting](#troubleshooting) and don't run `flash stock`.

**If it prints `NOT FINISHED` or `MISMATCH`, or stops after its line `before:` without `refused`, leave the dock on and
connected and restart nothing.** The half that boots may be empty already, even without a `sent` line. The stock firmware
still runs from memory and can write the flash again. **[simulated]**

```sh
flash stock --go
```

If the tool says that the flash is right but its write protection is off, run `flash protect --go` instead.

## 6. Start it

```sh
flash activate --go
```

**[on the dock]** The dock restarts and comes back as another USB device after about two seconds:

```sh
lsusb -d 3801:0001
sudo python3 $T/ut3g_ctl.py status
```

Look for `'boots': 1, 'releases': 0, 'proven': False` and for the `version` of `$W/fw/ut3g.json` in the product name.
`PERST 01` means that the slot is held in reset.

Use only `activate` for this. tinygrad's `flash.py` sends another restart command, which leaves a UT3G idle without slot
power. **[simulated]**

### The three-minute rule

Until you mark the firmware as proven, the dock goes back to its stock firmware when it has been on for 180 seconds and no
PC has used it. A Linux PC counts as soon as it has set up the USB device. A dock that is switched on without a PC is a
stock dock again after three minutes. **[simulated]** It has most likely happened once on the dock, with an earlier build: the stock
firmware was back, and nobody had flashed it.

Don't switch a dock off between the third and the fifth minute after such a start, because it may be writing its flash.

When you trust the firmware, or if the dock has to stay on without a PC, switch the rule off:

```sh
sudo python3 $T/ut3g_ctl.py proven           # [simulated]
```

## 7. First link

If the slot is empty, switch the dock off, put the card in and switch the dock on. If the card has its own supply, switch
that on after the dock and wait until the card has started.

```sh
sudo python3 $T/ut3g_link.py try             # stops before the release
sudo python3 $T/ut3g_link.py try --go        # lets the card out of reset
```

**[on the dock]** A good log has these lines, followed by the PCI IDs of the two bridges in the dock and of your card
on bus 2:

```text
RELEASE
LTSSM 78 L0  B431 0C  PERST# released
```

The log is also saved in `/tmp/ut3g`. From now on the [driver](../../README.md#with-a-dock) works.

```sh
cargo build --release --bins --examples
target/release/xbctl list                                 # prints BUS:ADDRESS, for example 2:3
sudo target/release/xbctl -d 2:3 info                     # "ltssm": "78"
sudo target/release/examples/config_space -d 2:3
```

`xbctl up` does the same release as `ut3g_link.py try --go`. The firmware carries it out once per dock start and counts
further ones as `refused`, so a second `xbctl up` doesn't reset the card. To reset it, switch the dock off and on. To train
the link again without a reset, use `ut3g_ctl.py retrain`. **[simulated]**

## 8. Read the state

`ut3g_ctl.py status` shows:

| Field | Meaning |
| --- | --- |
| `boots` | starts since the dock got power |
| `releases` | how often the card was let out of reset |
| `refused` | requests for slot power or reset that were not carried out |
| `proven` | `True` switches the three-minute rule off |
| `restore` | `0` idle, `1` running, `2` stock firmware restored and compared, `129` copy not usable and nothing erased, `130` written three times and still wrong |
| `ltssm` | state of the link after the last release; `78` is a working link |
| `ticks` | tenths of a second spent waiting for a PC |

`ut3g_link.py snapshot` prints the registers for PCIe, slot power and the PHY.

## 9. Back to the stock firmware

Switch a card's own supply off first.

**With a PC. [simulated]** This also works after `proven`.

```sh
sudo python3 $T/ut3g_ctl.py restore
```

Keep the dock on until the tool prints one of the results below. The dock doesn't answer while it writes, so lines with
`busy` are normal. If the tool ends in any other way, leave the dock on and look at `status`.

| Result | What to do |
| --- | --- |
| `stock firmware is back in region 0, compared` | switch the dock off and on; it comes back as `2065:2463` |
| `FAILED 129` | this try erased nothing and the open firmware is still there. After an earlier `FAILED 130` it isn't: leave the dock on and run `restore` again |
| `FAILED 130` | leave the dock on and run `restore` again |
| `NOT FINISHED` | leave the dock on and look at `status` until `restore` is no longer 1 |

**Without a PC, unless the firmware is marked as proven. [simulated]**

1. Pull the USB cable.
2. Switch the dock off and on.
3. Leave it on for five minutes without USB.
4. Plug the cable in while the dock is still on, and run `lsusb`.

With `2065:2463` the stock firmware is back. With `3801:0001` it isn't: leave the dock on and use `restore` as above. If
nothing shows up, leave the dock on for another five minutes and look again. If there is still nothing, switch it off and
on. A dock that stays silent after that needs the SPI programmer.

**Before step 6**, while the stock firmware still runs: `flash stock --go`. **[simulated]**

Then read the flash as in step 2 and compare the first half with your backup. The number of `sgN` can have changed.

```sh
sudo python3 $T/stock_read.py $G dump 0x40000 "$W/after.bin"; sudo chown "$USER" "$W/after.bin"
cmp -n 131072 "$W/backup1.bin" "$W/after.bin"
```

### When the dock no longer starts

This happens if the power or the cable fails while the first half is being written, or if the firmware hangs before its
main loop, where the rescue code runs. Then only the SPI programmer helps. **[not tried]**

1. Look up the flash chip's supply voltage in its datasheet and set the programmer to it.
2. Switch the dock off and disconnect it from everything.
3. Clip onto the flash, read its ID (`85 40 12`) and save what is in it.
4. Clear the protection bits `1C` in the status register.
5. Write all 256 KiB of `backup1.bin` and compare.

## Troubleshooting

| What you see | What to do |
| --- | --- |
| no `sgN` with the model `ASM246X` | check power and cable; `lsusb` shows `2065:2463` for stock and `3801:0001` for the open firmware |
| `RDID ffffff`, or a dump full of `55` | the flash wasn't selected: don't use that dump, read again |
| `NOT USABLE` | read again; if it stays, don't flash this dock |
| `refused: this image was built for another backup` | build again with your backup |
| `refused: flash holds ...` | a step is missing: run `flash verify`. For `UNKNOWN`, compare a new dump with the backup |
| `this is not SDCC 4.5.0 #15242` | use the package `sdcc` of Debian 13 or Ubuntu 26.04 |
| the dock is `2065:2463` again | the three-minute rule restored it. `flash verify` says `stock, stock copy in region 1`; go on with step 5 |
| `NO LINK` | card and dock off, check seat and power, start again |
| the dock leaves USB and comes back in the first minute after it was switched on | wait until it has stayed there for two minutes, then go on with step 7 |
| the dock runs at 480 Mb/s (USB 2) after a restart of the PC | switch card and dock off and on. If `releases` is still 0, `sudo python3 $T/ut3g_ctl.py reboot-rom` is enough |

## Simulation

It runs your image on tinygrad's model of the 8051 core, which `build.py` has downloaded, with a modeled flash and link. It
takes a few minutes and ends with `ALL OK`.

```sh
UT3G_UPSTREAM="$W/fw/upstream" UT3G_STOCK="$W/backup1.bin" UT3G_IMAGE="$W/fw/ut3g.bin" python3 firmware/ut3g/sim/sim_fork.py
python3 firmware/ut3g/tests/test_ut3g.py     # the flash tool against a modeled dock
```

Without a dock, `sim/synthetic.py FILE` writes a made-up flash that can stand in for the backup in both.

## Files

| | |
| --- | --- |
| `build.py` | downloads tinygrad's source and builds the image |
| `board.c` | our part of the firmware |
| `image.py` | checks a backup and reads the checksums the rescue code needs |
| `tools/stock_read.py`, `tools/ut3g_flash.py` | read and write the flash through the stock firmware |
| `tools/ut3g_ctl.py`, `tools/ut3g_link.py` | state, rescue and link of the open firmware |
| `sim/`, `tests/` | simulation and tests |

## Trademarks

Independent community project; not affiliated with, endorsed by, or sponsored by ASMedia Technology Inc. or ADT-Link. ASMedia and ADT-Link are trademarks or registered trademarks of their respective owners.
