<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# AGENTS.md

Instructions for AI coding agents working in this repository. `CLAUDE.md` is a symlink to this file.

The crate `xbridge` reaches a PCIe device in an ASM2464PD dock over USB 3, from user space. [README.md](README.md) covers the
dock and its firmware, [driver/README.md](driver/README.md) the API.

## Layout

A Cargo workspace, edition 2024. All code is in `driver/`.

| Path | Content |
| --- | --- |
| `crates/xbridge/` | the library: `usb.rs` transfers, `bridge.rs` requests of the dock's firmware, `pcie.rs` config space and BARs, `buffer.rs` the 512 KiB buffer, `edma.rs` DesignWare eDMA, `device.rs` the device and the trait for drivers |
| `crates/xbridge-model/` | software model of a dock with a device in it, and the tests of the library |
| `crates/xbridge-nvme/` | NVMe driver and its tests |
| `crates/xbctl/` | command line tool and examples |
| `crates/xbridge-capi/`, `include/xbridge.h`, `python/xbridge.py` | the same library for C and Python |
| `compare/` | sends equal requests through version 0.1.0 (C and Python, from the git history) and this one |

## Build and test

```sh
cargo test --workspace                # the tests on the software model
driver/ci/test.sh                     # everything: format, clippy, tests, C and Python interface
driver/compare/compare.sh             # comparison with version 0.1.0; needs the git history, make, a C compiler and Python 3.12
```

CI runs both scripts on Linux and macOS. Warnings are errors. The USB code has never talked to a real dock.

## Rules

- Work with `--emulator`. Commands with `-d BUS:ADDRESS` reach a real dock and card: run them only when the user asks.
- After a failed bulk transfer or stream, stop. The dock has to be switched off and on before the next one.
- A change to `include/xbridge.h` also goes into `crates/xbridge-capi`, `python/xbridge.py` and `ci/link.c`.
- `unsafe` is only for `crates/xbridge-capi` and `compare/`; the other crates forbid it.
- Give every new function a test on the software model.
- Start each source file with the SPDX line and the copyright line of its neighbors.
- Take no code from tinygrad/asm2464pd-firmware: it has no license. [NOTICE](NOTICE) says what the driver knows from it.
