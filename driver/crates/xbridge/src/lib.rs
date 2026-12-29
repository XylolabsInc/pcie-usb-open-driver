// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Reach the PCIe device in an ASM2464PD dock over USB 3, without a kernel driver.
//!
//! A [`Bridge`] is one session with a dock. It sends PCIe packets, finds the device and gives its BARs addresses, and
//! moves data through the dock's buffer. A [`Device`] is the PCIe device behind it, and a [`Driver`] is what you write
//! for yours.
//!
//! ```no_run
//! # #[cfg(feature = "usb")]
//! # fn main() -> xbridge::Result<()> {
//! let dock = xbridge::docks()?.into_iter().next().ok_or(xbridge::Error::NoDevice)?;
//! let mut device = xbridge::Device::find(xbridge::Bridge::open(dock)?)?;
//! device.setup()?;
//! println!("{} register 0: {:08x}", device.id(), device.read32(0, 0)?);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "usb"))]
//! # fn main() {}
//! ```
#![forbid(unsafe_code)]

mod bridge;
mod buffer;
mod clock;
mod device;
mod edma;
mod error;
mod pcie;
mod transport;
#[cfg(feature = "usb")]
mod usb;

pub use bridge::{Bridge, Packet, UsbSpeed};
pub use buffer::BulkRead;
pub use device::{Device, DeviceId, Driver};
pub use edma::{DmaConfig, Trigger};
pub use error::{Error, Result};
pub use pcie::{Bar, Function};
pub use transport::{Setup, Ticket, Transport};
#[cfg(feature = "usb")]
pub use usb::{Dock, docks};

/// Where the device sees the dock's buffer.
pub const SRAM_BASE: u64 = 0x20_0000;
/// Size of the buffer.
pub const SRAM_SIZE: usize = 0x8_0000;
/// Half of the buffer, the most that one bulk transfer moves.
pub const HALF: usize = 0x4_0000;
/// Bulk transfers start at a multiple of this.
pub const SLOT: usize = 0x4000;
/// The size of a bulk transfer is a multiple of this.
pub const SECTOR: usize = 512;
/// Where the device sees the page for status words.
pub const SYS_BASE: u64 = 0x82_0000;
/// Where the device sees the completion page. A zero word at offset 12 or an NVMe completion ends a bulk read.
pub const CQ_BASE: u64 = 0x82_2000;
/// The first 4 KiB of the buffer in the memory of the dock's processor.
pub const SRAM_XDATA: u16 = 0xf000;
/// The status page in the memory of the dock's processor.
pub const SYS_XDATA: u16 = 0xa000;
/// The completion page in the memory of the dock's processor.
pub const CQ_XDATA: u16 = 0xb800;
/// State of the PCIe link in the memory of the dock's processor.
pub const LTSSM: u16 = 0xb450;
/// The value at [`LTSSM`] when the link is up.
pub const LINK_UP: u8 = 0x78;

/// The bridges pass on 32-bit addresses from here ...
pub const MMIO_BASE: u64 = 0x1000_0000;
/// ... to here,
pub const MMIO_END: u64 = 0x1_0000_0000;
/// and 64-bit prefetchable ones from here ...
pub const PREFETCH_BASE: u64 = 0x8_0000_0000;
/// ... to here.
pub const PREFETCH_END: u64 = 0x10_0000_0000;
