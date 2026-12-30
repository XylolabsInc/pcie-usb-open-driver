// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::{Bar, Bridge, Error, MMIO_BASE, PREFETCH_BASE, Result};
use std::fmt;

/// What a PCIe device says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceId {
    /// Vendor ID.
    pub vendor: u16,
    /// Device ID.
    pub device: u16,
    /// Class, subclass and interface, for example 0x010802 for NVMe.
    pub class: u32,
    /// Revision.
    pub revision: u8,
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.device)
    }
}

/// The PCIe device behind a dock.
#[derive(Debug)]
pub struct Device {
    bridge: Bridge,
    bus: u8,
    id: DeviceId,
    bars: [Bar; 6],
}

impl Device {
    /// Find the device and open the bridge windows to it. Its registers are only read.
    pub fn find(mut bridge: Bridge) -> Result<Self> {
        let bus = bridge.pcie_find()?;
        let id = bridge.config_read(bus, 0, 4)?;
        let class = bridge.config_read(bus, 8, 4)?;
        let id = DeviceId { vendor: id as u16, device: (id >> 16) as u16, class: class >> 8, revision: class as u8 };
        Ok(Self { bridge, bus, id, bars: [Bar::default(); 6] })
    }

    /// Give the BARs addresses. Bus mastering is off afterwards.
    pub fn setup(&mut self) -> Result<&[Bar; 6]> {
        self.bars = self.bridge.pcie_bars(self.bus)?;
        self.bridge.pcie_assign(self.bus, &mut self.bars, MMIO_BASE, PREFETCH_BASE)?;
        Ok(&self.bars)
    }

    /// Like [`setup`](Self::setup), but leaves the addresses alone if the device decodes memory already.
    pub fn map(&mut self) -> Result<&[Bar; 6]> {
        if self.bridge.config_read(self.bus, 4, 2)? & 2 == 0 {
            return self.setup();
        }
        self.bars = self.bridge.pcie_bars(self.bus)?;
        Ok(&self.bars)
    }

    /// Vendor, device and class.
    pub fn id(&self) -> DeviceId {
        self.id
    }

    /// PCIe bus of the device.
    pub fn bus(&self) -> u8 {
        self.bus
    }

    /// The BARs as of the last [`setup`](Self::setup) or [`map`](Self::map).
    pub fn bars(&self) -> &[Bar; 6] {
        &self.bars
    }

    /// The session, for everything else.
    pub fn bridge(&mut self) -> &mut Bridge {
        &mut self.bridge
    }

    /// Give the session back.
    pub fn into_bridge(self) -> Bridge {
        self.bridge
    }

    /// PCIe address of `size` bytes in a memory BAR.
    pub fn address(&self, bar: usize, offset: u64, size: usize) -> Result<u64> {
        let bar = self.bars.get(bar).filter(|bar| bar.is_memory()).ok_or(Error::InvalidArgument)?;
        let end = offset.checked_add(size as u64).ok_or(Error::InvalidArgument)?;
        if end > bar.size {
            return Err(Error::InvalidArgument);
        }
        let address = bar.address.checked_add(offset).ok_or(Error::InvalidArgument)?;
        if size > 0 && address.checked_add(size as u64 - 1).is_none() {
            return Err(Error::InvalidArgument);
        }
        Ok(address)
    }

    /// Read a register.
    pub fn read32(&mut self, bar: usize, offset: u64) -> Result<u32> {
        let address = self.address(bar, offset, 4)?;
        self.bridge.read32(address)
    }

    /// Write a register.
    pub fn write32(&mut self, bar: usize, offset: u64, value: u32) -> Result<()> {
        let address = self.address(bar, offset, 4)?;
        self.bridge.write32(address, value)
    }

    /// Read a part of a BAR as a stream. See [`Bridge::read`].
    pub fn read(&mut self, bar: usize, offset: u64, data: &mut [u8]) -> Result<()> {
        let address = self.address(bar, offset, data.len())?;
        self.bridge.read(address, data)
    }

    /// Write a part of a BAR as a stream.
    pub fn write(&mut self, bar: usize, offset: u64, data: &[u8]) -> Result<()> {
        let address = self.address(bar, offset, data.len())?;
        self.bridge.write(address, data)
    }

    /// Read 1, 2 or 4 bytes of the config space.
    pub fn config_read(&mut self, register: u32, size: usize) -> Result<u32> {
        self.bridge.config_read(self.bus, register, size)
    }

    /// Write 1, 2 or 4 bytes of the config space.
    pub fn config_write(&mut self, register: u32, value: u32, size: usize) -> Result<()> {
        self.bridge.config_write(self.bus, register, value, size)
    }

    /// Let the device send its own reads and writes, or stop it.
    pub fn bus_master(&mut self, on: bool) -> Result<()> {
        self.bridge.pcie_master(self.bus, on)
    }
}

/// A driver for one kind of PCIe device.
///
/// ```
/// use xbridge::{Device, DeviceId, Driver, Error, Result};
///
/// struct Counter<'d>(&'d mut Device);
///
/// impl<'d> Driver<'d> for Counter<'d> {
///     type Error = Error;
///
///     fn matches(id: DeviceId) -> bool {
///         id.vendor == 0x1234 && id.device == 0x0001
///     }
///
///     fn start(device: &'d mut Device) -> Result<Self> {
///         device.setup()?;
///         Ok(Self(device))
///     }
///
///     fn stop(self) -> Result<()> {
///         self.0.bus_master(false)
///     }
/// }
/// ```
pub trait Driver<'d>: Sized {
    /// The driver's own error, which can hold one of the bridge.
    type Error: From<Error>;

    /// True if the driver knows this device.
    fn matches(id: DeviceId) -> bool;

    /// Take the device and bring it into operation.
    fn start(device: &'d mut Device) -> std::result::Result<Self, Self::Error>;

    /// Bring the device to rest, with bus mastering off.
    fn stop(self) -> std::result::Result<(), Self::Error>;

    /// [`start`](Self::start) after a look at the ID. [`Error::NoDevice`] if the driver doesn't know the device.
    fn attach(device: &'d mut Device) -> std::result::Result<Self, Self::Error> {
        if Self::matches(device.id()) { Self::start(device) } else { Err(Error::NoDevice.into()) }
    }
}
