<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# AGENTS.md

Instructions for AI coding agents working in this repository. `CLAUDE.md` is a symlink to this file.

`libxbridge` reaches a PCIe device in an ASM2464PD dock over USB 3, from user space. [README.md](README.md) covers the
dock and its firmware, [driver/README.md](driver/README.md) the API.

## Layout

All code is in `driver/`: C17 on libusb, and Python 3.12 or newer without packages.

| Path | Content |
| --- | --- |
| `include/xbridge.h` | the public interface; `include/internal.h` is shared by the C files only |
| `usb/`, `asm24/` | USB transfers, one program per dock; the requests of the dock's firmware |
| `pcie/`, `sram/`, `dwdma/` | config space and BARs; the dock's 512 KiB buffer; copies with a DesignWare eDMA |
| `python/xbridge.py` | the Python binding |
| `tools/xbctl`, `examples/` | command line tool and examples |
| `emulator/`, `tests/` | software model of a dock with a device in it, and the tests that use it |

## Build and test

```sh
make -C driver                        # builds into driver/build
driver/ci/test.sh                     # builds and runs every test on the software model
WITH_USB=0 BUILD=/tmp/xbridge-nousb driver/ci/test.sh   # without libusb
```

CI runs both test commands on Linux and macOS. Warnings are errors.

## Rules

- Work with `--emulator`. Commands with `-d BUS:ADDRESS` reach a real dock and card: run them only when the user asks.
- After a failed bulk transfer or stream, stop. The dock has to be switched off and on before the next one.
- A change to `include/xbridge.h` also goes into `python/xbridge.py` and [driver/README.md](driver/README.md).
- Give every new function a test on the software model.
- Start each source file with the SPDX line and the copyright line of its neighbors.
- Take no code from tinygrad/asm2464pd-firmware: it has no license. [NOTICE](NOTICE) says what the driver knows from it.
