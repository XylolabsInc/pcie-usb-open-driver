# Changelog

## Unreleased

Firmware for the ADT-Link UT3G: build around tinygrad's source, flash and rescue tools, guide, simulation.

## v0.2.1

Three faults that showed on a real dock are fixed. Update if you read from a device.

- After a program that had read from the device, the first read of the next one could run into the time limit. Opening the
  dock set the dock's packet count back but not the one in the PC. Now both start again.
- After a program that was killed during a read, the next read could start with 1 KiB of the old data, without an error.
  What v0.2.0 did against this was not enough. Opening the dock now drops the old packet.
- Bulk reads through the second half of the buffer did not end. `dma_read` and the NVMe driver now read through the first
  half only, and `sram_read_start` returns `Error::InvalidArgument` (`-EINVAL` in C) for the second.

New: `Bridge::check_reads` writes a random value to device memory and reads it back, so that a driver can make sure of this
when it starts. A transport of your own needs `Transport::set_interface` for `Bridge::take_over`.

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
