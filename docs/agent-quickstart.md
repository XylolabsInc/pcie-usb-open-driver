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
- Never write a dock's firmware yourself. Point the user to [With a dock](../README.md#with-a-dock).

## Steps

On a ready Linux or macOS machine, the first two lines print nothing and the third prints `python-ok`:

```sh
for c in git make cc pkg-config python3; do command -v "$c" >/dev/null || echo "missing $c"; done
pkg-config --exists libusb-1.0 || echo "missing libusb"
python3 -c 'import sys; print("python-ok" if sys.version_info >= (3, 12) else "need Python 3.12 or newer")'
```

What is missing comes with `sudo apt install build-essential git pkg-config python3 libusb-1.0-0-dev` on Debian or Ubuntu, and with
`brew install libusb pkgconf python` on macOS.

Build the library and read a modeled NVMe drive:

```sh
git clone https://github.com/XylolabsInc/pcie-usb-open-driver.git
cd pcie-usb-open-driver
make -C driver
driver/examples/nvme_identify.py --emulator
```

```text
model     Modeled NVMe controller
serial    MODEL-0001
firmware  1.0
capacity  1000000000000 bytes
namespaces 1
```

## What to ask for next

- "Run all tests." `driver/ci/test.sh` prints `OK` after the tests and then the state of the modeled dock.
- "List my docks and show the config space of the card." This needs a dock with the open firmware.
- "Write a driver for my card." [driver/README.md](../driver/README.md) explains the API, [AGENTS.md](../AGENTS.md) the rules for the code.

## Common failures

| Message | What to do |
| --- | --- |
| `no dock with the open firmware` | check the cable and that `lsusb` shows `3801:0001`; a dock with stock firmware isn't found |
| `Permission denied` | add the [udev rule](../driver/README.md#access-without-root) |
| `no link` | switch the dock off, put the card in, switch it on |
| `Input/output error` when a dock is opened | a bulk transfer is still armed: ask the user to switch the dock off and on |
