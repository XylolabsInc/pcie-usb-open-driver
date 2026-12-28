<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/xylolabs-lockup-dark.svg">
    <img src="assets/xylolabs-lockup.svg" alt="Xylolabs" width="360">
  </picture>
</p>

<h1 align="center">pcie-usb-open-driver</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--2.0--only-555555" alt="GPL-2.0-only license"></a>
  <img src="https://img.shields.io/badge/language-C%20%7C%20Python-007ec6" alt="Languages C and Python">
  <a href="driver/README.md"><img src="https://img.shields.io/badge/docs-read-007ec6" alt="Documentation"></a>
</p>

A user-space driver for PCIe devices in a USB dock with the ASMedia ASM2464PD, over plain USB 3. With open firmware in
the dock, a program on Linux or macOS can read and write the config space and BARs of a GPU, NVMe drive, FPGA or
accelerator and move data in bulk. It needs no Thunderbolt, USB4 or kernel driver.

The operating system doesn't see a PCIe device, so its own GPU or NVMe drivers won't attach. You write the device's
driver on top of this library, in C or Python.

## Try it without hardware

The repository has a software model of a dock with a device in it. On Debian or Ubuntu:

```sh
sudo apt install -y build-essential git pkg-config python3 libusb-1.0-0-dev
git clone https://github.com/XylolabsInc/pcie-usb-open-driver.git
cd pcie-usb-open-driver
make -C driver
driver/examples/config_space.py --emulator
driver/examples/nvme_identify.py --emulator
```

On macOS, `brew install libusb pkgconf python` replaces the first line. `driver/ci/test.sh` runs all tests.

## With a dock

The dock has to run the open firmware from [tinygrad/asm2464pd-firmware](https://github.com/tinygrad/asm2464pd-firmware),
with which it shows up on USB as `3801:0001`. The driver is written for commit
[`2315eb1`](https://github.com/tinygrad/asm2464pd-firmware/tree/2315eb104397b43255059c4e80aba60ef21984b9). It doesn't find a dock with
stock firmware, and this repository has no firmware.

If your dock still has its stock firmware, know this before you replace it:

- A failed write can leave a dock that only an SPI flash programmer brings back. Read out and keep the whole flash first.
- tinygrad's build is made for tinygrad's own board, and its `make flash` needs a debug connection to the chip. We haven't
  tried that build on a UT3G. A card may stay without power there.

Put the card in while the dock is off, switch it on and then:

```sh
driver/tools/xbctl list                        # prints BUS:ADDRESS, for example 2:3
driver/tools/xbctl -d 2:3 info                 # "ltssm": "78" means that the link to the card is up
driver/examples/config_space.py -d 2:3
driver/examples/bar.py -d 2:3 0 0x0 64         # 64 bytes of BAR0
```

On Linux, use `sudo` or add the [udev rule](driver/README.md#access-without-root).

## What you get

| | |
| --- | --- |
| Enumeration | walks down the bridges, numbers them and opens their memory windows |
| Config space | all 4 KiB, reads and writes of 1, 2 or 4 bytes |
| BARs | sizes, addresses, single reads and writes, streams; no I/O BARs |
| Bulk | through a 512 KiB buffer in the dock, which the device reads and writes as bus master |
| Interrupts | none: MSI and INTx don't reach the host, so drivers have to poll |
| Failed bulk transfer | the dock has to be switched off and on before the next one |
| Device access to host memory | none: the device reaches the dock's buffer and nothing behind it |
| Link | PCIe Gen3 x2, brought up by the firmware when the dock starts; `xbctl up` resets the card and does it again |

An earlier version of this library has run on a UT3G at a Linux PC, with one device and with a modified build of that
firmware: config space, BAR access and bulk transfers started by the device. tinygrad's unmodified build has answered
config, register and buffer requests in a simulation of the dock's processor, not yet in a dock.

Everything else has run with the software model only, for example:

- 32-bit, non-prefetchable and I/O BARs, so also NVMe drives and the NVMe example
- copies with a DesignWare eDMA (`xb_dma_copy`)
- devices behind another PCIe switch
- `xbctl up`, USB 2 and macOS

[driver/README.md](driver/README.md) explains the API and how to move data with your device.

## License

[GPL-2.0-only](LICENSE). [NOTICE](NOTICE) lists the software it works with and where its knowledge of the dock comes from.

## Trademarks

Independent community project; not affiliated with, endorsed by, or sponsored by ASMedia Technology Inc. or ADT-Link. ASMedia and ADT-Link are trademarks or registered trademarks of their respective owners.
