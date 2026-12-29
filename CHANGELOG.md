# Changelog

## v0.2.0

The library, the software model, `xbctl` and the examples are in Rust. New: the traits and types for drivers of PCIe devices, an
NVMe driver, and a modeled NVMe drive with a disk. `libxbridge` keeps its C interface and the Python binding, and no
longer needs libusb. The Python model and the Python versions of `xbctl` and the examples are gone.

Changes for C programs:

- A transport that calls back into the same `xb` gets `-EDEADLK`.
- `xb_sram_read_finish` with another size than at the start cancels the read and returns `-EIO`.
- Closing a session cancels its unfinished bulk reads first.

## v0.1.0

First version: driver library in C, Python binding, software model, `xbctl` and three examples.
