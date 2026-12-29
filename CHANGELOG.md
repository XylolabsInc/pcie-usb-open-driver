# Changelog

## Unreleased

The software model takes a model of your own device: `Model::with_device` and the trait `Card`.
`xbridge-capi` can be a dependency, so that C functions of your own driver work on the same session. New: `Bridge::timeout`.

## v0.2.0

The library, the software model, `xbctl` and the examples are in Rust. New: the traits and types for drivers of PCIe devices, an
NVMe driver, and a modeled NVMe drive with a disk. `libxbridge` keeps its C interface and the Python binding, and no
longer needs libusb. The Python model and the Python versions of `xbctl` and the examples are gone.

After a failed bulk transfer or stream, the library refuses further ones with `Error::Stopped` (`-EIO` in C), as in v0.1.0. The dock
then has to be switched off and on.

Opening a dock now also drops the packet that a killed program left in the middle of a read. Before, the next read started with
it, and its data was shifted without an error.

Changes for C programs:

- A transport that calls back into the same `xb` gets `-EDEADLK`.
- `xb_sram_read_finish` with another size than at the start cancels the read and returns `-EIO`.
- Closing a session cancels its unfinished bulk read first.
- While a bulk read waits for its `xb_sram_read_finish`, other bulk transfers and `xb_mem_read` get `-EBUSY`, and nothing is sent.
- A second `xb_sram_read_finish` with the same cookie returns `-EINVAL`.
- `xb_pcie_assign` leaves the BARs as they were if it fails.

## v0.1.0

First version: driver library in C, Python binding, software model, `xbctl` and three examples.
