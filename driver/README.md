<!-- SPDX-License-Identifier: GPL-2.0-only
     Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc. -->

# Driver library

The library is the crate [xbridge](crates/xbridge). It is not on crates.io, so name the repository in your `Cargo.toml`:

```toml
[dependencies]
xbridge = { git = "https://github.com/XylolabsInc/pcie-usb-open-driver" }

[dev-dependencies]
xbridge-model = { git = "https://github.com/XylolabsInc/pcie-usb-open-driver" }
```

`cargo doc --open` in this repository shows the whole interface.

| Directory | |
| --- | --- |
| `crates/xbridge/` | USB, PCIe packets, config space, BARs, the dock's buffer, copies with a DesignWare eDMA |
| `crates/xbridge-model/` | software model of the dock with a made-up device, an NVMe controller or a model of your own |
| `crates/xbridge-nvme/` | NVMe driver |
| `crates/xbctl/` | the command line tool `xbctl` and the examples |
| `crates/xbridge-capi/`, `include/`, `python/` | the library for C and Python programs |
| `compare/` | comparison with version 0.1.0, which was in C |

## A first program

```rust
use xbridge::{Bridge, Device, Error};

fn main() -> xbridge::Result<()> {
    let dock = xbridge::docks()?.into_iter().next().ok_or(Error::NoDevice)?;
    let mut device = Device::find(Bridge::open(dock)?)?;
    device.setup()?; // gives the BARs addresses
    println!("{} {:08x}", device.id(), device.read32(0, 0)?); // IDs and the first register of BAR0
    Ok(())
}
```

`setup()` assigns new addresses. If another program has already set the device up, `map()` keeps them. The link has to
be up first: `xbctl info` shows `"ltssm": "78"`. If it isn't, `xbctl up` resets the card and tries again; a UT3G does that
once per start of the dock.

The examples go further. Each takes `-d BUS:ADDRESS` or `--emulator`.

| Example | |
| --- | --- |
| [config_space](crates/xbctl/examples/config_space.rs) | bridges, IDs, link speed, capabilities, BARs, dump of the config space |
| [bar](crates/xbctl/examples/bar.rs) | dump of a part of a BAR |
| [nvme_identify](crates/xbctl/examples/nvme_identify.rs) | asks an NVMe controller for its identify data |
| [nvme_read](crates/xbctl/examples/nvme_read.rs) | dump of blocks of an NVMe drive |

## A driver for your device

A driver implements the trait `Driver`: `matches` looks at the IDs, `start` brings the device into operation and `stop`
brings it to rest. `YourDriver::attach(&mut device)` calls the first two. The driver keeps the `Device` as long as it runs.

[xbridge-nvme](crates/xbridge-nvme/src) is a complete one:

```rust
let mut nvme = Nvme::attach(&mut device)?;
let mut disk = nvme.disk(1)?;
let mut data = vec![0; 8 * disk.block_size()];
disk.read(0, &mut data)?;
nvme.stop()?;
```

`disk.write` returns `Error::ReadOnly` until the program has called `disk.allow_writes()`.

For tests, `Bridge::with_transport(Model::new(), false)` opens a session with the software model. The model lists every
wrong access in `errors`.

## Registers

`read32` and `write32` send one packet. A read waits for the answer and ends with an error if none comes. A memory
write has no answer in PCIe, so a write to a wrong address looks like a success.

`read` and `write` stream 4-byte packets and are much faster for larger blocks. They have
no time limit in the dock: an address that never answers can hang it until you switch it off. Try a new address with
`read32` first.

The bridges pass on 32-bit addresses from `0x10000000` and 64-bit prefetchable ones from 32 to 64 GiB. A device whose BARs
don't fit gets `Error::OutOfRange`, for example a GPU with a BAR of 32 GiB and a second 64-bit prefetchable
one. I/O BARs are listed but get no address. The library finds devices behind up to four bridges, two of which are in the dock.

Memory packets always have the header for 64-bit addresses, also below 4 GiB, where PCIe asks for the short one. Some
devices, such as an FPGA with a core of its own, may refuse them there.

## Bulk transfers

The device can't reach the memory of the host. Both sides use a 512 KiB buffer in the dock, which the device sees at
PCIe address `0x200000`.

From host to device:

1. The host fills up to 256 KiB with `sram_write`.
2. The device reads them from `0x200000` plus the offset, with its own DMA engine, and signals that it is done.

While it reads one half, the host can fill the other.

From device to host:

1. The host arms the transfer with `sram_read_start`.
2. The device writes the data into the buffer and then a zero word to `0x82200C`. That word sends the data on its way.
3. The host collects them with `sram_read_finish`.

Reads go through the first half of the buffer only, at offset 0. On a real dock, a read at the second half did not end.

Until then, other bulk transfers and `read` return `Error::Busy`. Single packets and `write` go on
working, for the registers that start the device. Don't call `write` once the device can end the read: whether the dock keeps
the two apart is not known.

The device needs `bus_master(true)` for this. Turn it off again when you are done. How you start a copy depends
on the device; for a DesignWare eDMA, `dma_configure`, `dma_write` and `dma_read`
do all of it.

Without a DMA engine that can write the last word, `xdata_read` at `0xF000` still reads the first 4 KiB of the buffer,
slowly. The NVMe driver does this with the answers to identify.

If a program is killed while a bulk read is armed, opening the dock fails with `Error::Io` until you switch the dock off and on.
Do that after a failed bulk transfer too, even if a new session opens without an error.

A stream that a killed program left behind is ended when the dock is opened, and its last packet is dropped. To make sure
that no old data is left, a driver can call `check_reads` when it starts. It writes a random value to 1 KiB of device
memory, reads it back and returns an error if anything else comes.

After a failed bulk transfer or stream, the library refuses more of both in that session with
`Error::Stopped`. Switch the dock off and on, then open it again.

## Waiting for the device

There are no interrupts. Poll a register of the device, or let it write a word to `0x820800` and wait for that with
`fence_wait`. The second way saves a round trip through PCIe.

## C and Python

`make -C driver` builds `libxbridge` into `driver/build`; `BUILD=DIR` changes that, and `WITH_USB=0` leaves the USB code out.
[include/xbridge.h](include/xbridge.h) has the functions, which return 0 or a negative errno.
[python/xbridge.py](python/xbridge.py) binds them for Python 3.12 or newer and needs no packages. If you build elsewhere, set
`XBRIDGE_LIBRARY` to the path of the library.

```python
import sys
sys.path.insert(0, "driver/python")
from xbridge import Bridge, docks

with Bridge(device=docks()[0]) as b:
    bars = b.setup()
    print(hex(b.cfg_read(0)), hex(b.read32(bars[0].address)))
```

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
