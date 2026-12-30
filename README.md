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
  <img src="https://img.shields.io/badge/language-Rust-007ec6" alt="Language Rust">
  <a href="driver/README.md"><img src="https://img.shields.io/badge/docs-read-007ec6" alt="Documentation"></a>
</p>

A user-space driver for PCIe devices in a USB dock with the ASMedia ASM2464PD, over plain USB 3. With open firmware in
the dock, a program on Linux or macOS can read and write the config space and BARs of a GPU, NVMe drive, FPGA or
accelerator and move data in bulk. It needs no Thunderbolt, USB4 or kernel driver.

The operating system doesn't see a PCIe device, so its own GPU or NVMe drivers won't attach. You write the device's
driver on top of this library, in Rust. An NVMe driver is included. C and Python programs can use the library too.

Version 0.1.0 was written in C. The Rust version sends the same requests in the comparison on the software model, and its USB code
runs against that model.

## Quickstart with agents

Give your coding agent this prompt:

```text
Set up https://github.com/XylolabsInc/pcie-usb-open-driver by following its docs/agent-quickstart.md
```

## Slowstart for humans

You can start without a dock: the repository has a software model of one, with a device in it. You need Rust 1.89 or newer from
[rustup.rs](https://rustup.rs). On Debian or Ubuntu:

```sh
sudo apt install -y build-essential git
git clone https://github.com/XylolabsInc/pcie-usb-open-driver.git
cd pcie-usb-open-driver
cargo run --example config_space -- --emulator
cargo run --example nvme_identify -- --emulator
```

The last command reads the modeled NVMe drive:

```text
model     Modeled NVMe controller
serial    MODEL-0001
firmware  1.0
capacity  1000000000000 bytes
namespaces 1
```

On macOS, `xcode-select --install` replaces the first line. `driver/ci/test.sh` runs all tests.

## With a dock

The dock has to run open firmware, with which it shows up on USB as `3801:0001`. The driver doesn't find a dock with stock
firmware.

For the ADT-Link UT3G, [firmware/ut3g](firmware/ut3g/README.md) builds that firmware, writes it over USB and brings the stock
firmware back. A failed write needs an SPI flash programmer. Read the whole page before you start.

tinygrad's own board takes [tinygrad/asm2464pd-firmware](https://github.com/tinygrad/asm2464pd-firmware) as it is, at commit
[`2315eb1`](https://github.com/tinygrad/asm2464pd-firmware/tree/2315eb104397b43255059c4e80aba60ef21984b9).

Put the card in while the dock is off, switch it on and then:

```sh
cargo build --release --bins --examples
cd target/release
./xbctl list                                   # prints BUS:ADDRESS, for example 2:3
./xbctl -d 2:3 up                              # UT3G only: lets the card out of reset
./xbctl -d 2:3 info                            # "ltssm": "78" means that the link to the card is up
./examples/config_space -d 2:3
./examples/bar -d 2:3 0 0x0 64                 # 64 bytes of BAR0
./examples/nvme_read -d 2:3                    # the first block of an NVMe drive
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
| Failed bulk transfer | the library refuses the next ones; switch the dock off and on, then open it again |
| Device access to host memory | none: the device reaches the dock's buffer and nothing behind it |
| Link | PCIe Gen3 x2, brought up when the dock starts, or on a UT3G once per start with `xbctl up` |

Version 0.1.0 was developed with an ADT-Link UT3G on a Linux PC.

Our firmware is built around [tinygrad/asm2464pd-firmware](https://github.com/tinygrad/asm2464pd-firmware), and most of what we know
about the chip's registers comes from tinygrad's work.

[driver/README.md](driver/README.md) explains the API, how to write a driver and how to move data with your device.

## License

[GPL-2.0-only](LICENSE). [NOTICE](NOTICE) lists the software it works with and where its knowledge of the dock comes from.

## Trademarks

Independent community project; not affiliated with, endorsed by, or sponsored by ASMedia Technology Inc. or ADT-Link. ASMedia and ADT-Link are trademarks or registered trademarks of their respective owners.
