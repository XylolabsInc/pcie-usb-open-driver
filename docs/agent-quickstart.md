<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# Set up pcie-usb-open-driver with a coding agent

Give your coding agent this prompt:

```text
Set up https://github.com/XylolabsInc/pcie-usb-open-driver by following its docs/agent-quickstart.md
```

Start it in an empty folder.

## For the agent

- Run the checks in [Steps](#steps). If a tool is missing, ask the user before you install it.
- Follow the steps as far as the NVMe example and stop there. They need no root and no dock.
- Show the user the real output and say whether it matches.
- Ask before you use `sudo` or open a real dock with `-d BUS:ADDRESS`.
- Never write a dock's firmware yourself. Point the user to its [guide](../firmware/ut3g/README.md).

## Steps

On a ready Linux or macOS machine, the first line prints nothing and the second a version from 1.89 on:

```sh
for c in git cc cargo; do command -v "$c" >/dev/null || echo "missing $c"; done
rustc --version
```

`git` and `cc` come with `sudo apt install build-essential git` on Debian or Ubuntu, and with `xcode-select --install` on
macOS. Rust comes from [rustup.rs](https://rustup.rs).

Build the driver and read a modeled NVMe drive:

```sh
git clone https://github.com/XylolabsInc/pcie-usb-open-driver.git
cd pcie-usb-open-driver
cargo run --example nvme_identify -- --emulator
```

```text
model     Modeled NVMe controller
serial    MODEL-0001
firmware  1.0
capacity  1000000000000 bytes
namespaces 1
```

## What to ask for next

- "Run all tests." `cargo test --workspace` needs nothing else. `driver/ci/test.sh` also checks the format, clippy and the C and Python
  interface; it needs `make` and Python 3.12.
- "List my docks and show the config space of the card." This needs a dock with the open firmware.
- "Write a driver for my card." [driver/README.md](../driver/README.md) explains the trait for drivers and the API, [AGENTS.md](../AGENTS.md) the rules for the code.

## Common failures

| Message | What to do |
| --- | --- |
| `no dock with the open firmware` | check the cable and that `lsusb` shows `3801:0001`; a dock with stock firmware isn't found |
| `permission denied` | add the [udev rule](../driver/README.md#access-without-root) |
| `no link` | switch the dock off, put the card in, switch it on; on a UT3G run `xbctl up` |
| `input/output error` when a dock is opened | a bulk transfer is still armed: ask the user to switch the dock off and on |
