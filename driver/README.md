<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# Driver library

`libxbridge` is a C17 library on libusb. [include/xbridge.h](include/xbridge.h) is its interface, and
[python/xbridge.py](python/xbridge.py) binds it for Python 3.12 or newer.

```sh
make -C driver          # builds into driver/build; BUILD=DIR changes that
driver/ci/test.sh       # builds and tests against the software model
```

If you build elsewhere, set `XBRIDGE_LIBRARY` to the path of the library for the Python programs. `WITH_USB=0` builds
without libusb, for the model only.

| Directory | |
| --- | --- |
| `usb/`, `asm24/` | USB transfers, one program per dock; the requests of the dock's firmware |
| `pcie/` | config space, bridges, BARs, capabilities, bus mastering |
| `sram/` | the 512 KiB buffer in the dock |
| `dwdma/` | copies with a DesignWare eDMA inside the device |
| `python/`, `tools/`, `examples/` | binding, `xbctl`, examples |
| `emulator/`, `tests/` | software model of the dock with a made-up device and an NVMe controller |

## A first program

```python
import sys
sys.path.insert(0, "driver/python")
from xbridge import Bridge, docks

with Bridge(device=docks()[0]) as b:
    bars = b.setup()                      # finds the device and gives its BARs addresses
    print(hex(b.cfg_read(0)))             # device and vendor ID
    print(hex(b.read32(bars[0].address))) # first register of BAR0
```

`setup()` assigns new addresses. If another program has already set the device up, `map()` keeps them. The link has to
be up first: `xbctl info` shows `"ltssm": "78"`. If it isn't, `xbctl up` resets the card and tries again.

Three examples go further. Each takes `-d BUS:ADDRESS` or `--emulator`.

| Example | |
| --- | --- |
| [config_space.py](examples/config_space.py) | bridges, IDs, link speed, capabilities, BARs, dump of the config space |
| [bar.py](examples/bar.py) | dump of a part of a BAR |
| [nvme_identify.py](examples/nvme_identify.py) | resets an NVMe controller and asks for its identify data; the queues are in the dock |

## Registers

`xb_tlp` (`read32`, `write32`) sends one packet. A read waits for the answer and ends with an error if none comes. A memory
write has no answer in PCIe, so a write to a wrong address looks like a success.

`xb_mem_read` and `xb_mem_write` (`read`, `write`) stream 4-byte packets and are much faster for larger blocks. They have
no time limit in the dock: an address that never answers can hang it until you switch it off. Try a new address with
`read32` first.

The bridges pass on 32-bit addresses from `0x10000000` and 64-bit prefetchable ones from 32 to 64 GiB. A device whose BARs
don't fit gets `ERANGE`, for example a GPU with a BAR of 32 GiB and a second 64-bit prefetchable one. I/O BARs are listed but get no
address. The driver finds devices behind up to four bridges, two of which are in the dock.

Memory packets always have the header for 64-bit addresses, also below 4 GiB, where PCIe asks for the short one. Some
devices, such as an FPGA with a core of its own, may refuse them there.

## Bulk transfers

The device can't reach the memory of the host. Both sides use a 512 KiB buffer in the dock, which the device sees at
PCIe address `0x200000`.

From host to device:

1. The host fills up to 256 KiB with `xb_sram_write`.
2. The device reads them from `0x200000` plus the offset, with its own DMA engine, and signals that it is done.

While it reads one half, the host can fill the other.

From device to host:

1. The host arms the transfer with `xb_sram_read_start`.
2. The device writes the data into the buffer and then a zero word to `0x82200C`. That word sends the data on its way.
3. The host collects them with `xb_sram_read_finish`.

The device needs `xb_pcie_master(b, bus, 1)` for this. Turn it off again when you are done. How you start a copy depends
on the device; for a DesignWare eDMA, `xb_dma_configure` and `xb_dma_copy` do all of it. That part has only run
with the software model.

Without a DMA engine that can write the last word, `xb_xdata_read` at `0xF000` still reads the first 4 KiB of the buffer,
slowly. The NVMe example does this.

A bulk transfer that failed, or a program that was killed in the middle of one, can leave the transfer armed in the dock.
Switch the dock off and on before you go on, also if a new session opens without an error. If the dock still reports an
armed transfer, opening it fails with `EIO`.

After a failed bulk transfer or stream, the library refuses more of both in that session.

## Waiting for the device

There are no interrupts. Poll a register of the device, or let it write a word to `0x820800` and wait for that with
`xb_fence_wait`. The second way saves a round trip through PCIe.

## Access without root

On Linux, this rule lets the user at the PC and the group `plugdev` open the dock:

```sh
sudo tee /etc/udev/rules.d/70-xbridge.rules >/dev/null <<'RULE'
SUBSYSTEM=="usb", ATTR{idVendor}=="3801", ATTR{idProduct}=="0001", MODE="0660", GROUP="plugdev", TAG+="uaccess"
RULE
sudo udevadm control --reload-rules
sudo udevadm trigger --action=change --subsystem-match=usb
```

Whoever can open the dock can also write its flash and reach the device behind it. If you used `sudo` before, remove
the old lock file: `sudo rm -f /tmp/xbridge-*.lock`.
