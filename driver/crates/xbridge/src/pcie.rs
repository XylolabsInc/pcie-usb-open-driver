// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::clock::{now, pause};
use crate::{Bridge, Error, MMIO_END, PREFETCH_END, Packet, Result};

const COMMAND: u32 = 0x04;
const HEADER: u32 = 0x0e;
const BAR0: u32 = 0x10;
const BUSES: u32 = 0x18;
/// The last bus the driver looks at, behind four bridges.
const MAX_BUS: u8 = 4;

/// Address of a PCIe function. A bus number alone means device 0, function 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    /// Bus number.
    pub bus: u8,
    /// Device on the bus, 0 to 31.
    pub device: u8,
    /// Function of the device, 0 to 7.
    pub function: u8,
}

impl From<u8> for Function {
    fn from(bus: u8) -> Self {
        Self { bus, device: 0, function: 0 }
    }
}

/// One of the six base address registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar {
    /// Number of the register, 0 to 5.
    pub index: u8,
    /// PCIe address, 0 if it has none yet.
    pub address: u64,
    /// Size in bytes, 0 if there is no BAR here.
    pub size: u64,
    /// The low bits of the register: 1 I/O, 4 64-bit, 8 prefetchable.
    pub flags: u32,
}

impl Bar {
    /// An I/O BAR. The dock's bridges pass no I/O cycles on, so it gets no address.
    pub fn is_io(&self) -> bool {
        self.flags & 1 != 0
    }

    /// Takes the next register too.
    pub fn is_64bit(&self) -> bool {
        self.flags & 7 == 4
    }

    /// Reads have no side effects.
    pub fn is_prefetchable(&self) -> bool {
        self.flags & 9 == 8
    }

    /// True if the BAR exists and is not I/O.
    pub fn is_memory(&self) -> bool {
        self.size != 0 && !self.is_io()
    }
}

impl Bridge {
    fn config_address(function: Function, register: u32, size: usize) -> Result<u64> {
        let Function { bus, device, function } = function;
        if device > 31 || function > 7 || register > 4095 || size > 4096 - register as usize {
            return Err(Error::InvalidArgument);
        }
        Ok(u64::from(bus) << 24 | u64::from(device) << 19 | u64::from(function) << 16 | u64::from(register))
    }

    /// Read 1, 2 or 4 bytes of config space.
    pub fn config_read(&mut self, function: impl Into<Function>, register: u32, size: usize) -> Result<u32> {
        let function = function.into();
        let address = Self::config_address(function, register, size)?;
        let packet = if function.bus == 0 { Packet::ConfigRead0 } else { Packet::ConfigRead1 };
        self.packet(packet, address, 0, size)
    }

    /// Write 1, 2 or 4 bytes of config space.
    pub fn config_write(
        &mut self,
        function: impl Into<Function>,
        register: u32,
        value: u32,
        size: usize,
    ) -> Result<()> {
        let function = function.into();
        let address = Self::config_address(function, register, size)?;
        let packet = if function.bus == 0 { Packet::ConfigWrite0 } else { Packet::ConfigWrite1 };
        self.packet(packet, address, value, size).map(drop)
    }

    /// Number the bridges down to the bus of the device and open their windows, [`MMIO_BASE`](crate::MMIO_BASE) and
    /// [`PREFETCH_BASE`](crate::PREFETCH_BASE).
    pub fn pcie_route(&mut self, endpoint: u8) -> Result<()> {
        if endpoint == 0 || endpoint > MAX_BUS {
            return Err(Error::InvalidArgument);
        }
        for bus in 0..endpoint {
            // An endpoint here means a wrong bus number: the writes below would hit its BARs.
            if self.config_read(bus, HEADER, 1)? & 0x7f != 1 {
                return Err(Error::NoDevice);
            }
            let buses = u32::from(endpoint) << 16 | u32::from(bus + 1) << 8;
            self.config_write(bus, BUSES, buses, 4)?;
            for (register, value) in [(0x20, 0xfff0_1000), (0x24, 0xfff1_0001), (0x28, 8), (0x2c, 15)] {
                self.config_write(bus, register, value, 4)?;
            }
            self.config_write(bus, COMMAND, 6, 2)?;
        }
        Ok(())
    }

    /// A device may answer "retry" for up to a second after its reset.
    fn identify(&mut self, bus: u8) -> Result<u32> {
        let end = now() + 1000;
        loop {
            match self.config_read(bus, 0, 4) {
                Err(Error::Retry) if now() < end => pause(),
                // Unsupported request: the bridge above has nothing behind it.
                Err(Error::Protocol) | Ok(0 | u32::MAX) => return Err(Error::NoDevice),
                result => return result,
            }
        }
    }

    /// Find the device and return its bus: walk down from bus 0 over device 0 of each bus, number bridges that have no
    /// number yet, and route to the first function that is not a bridge.
    ///
    /// The bus is 2 for a card in the slot of a UT3G and 4 behind one more PCIe switch. [`Error::NoDevice`]: nothing
    /// answers there. A dock that is routed already is only read before the route.
    pub fn pcie_find(&mut self) -> Result<u8> {
        let mut numbers = [0; MAX_BUS as usize];
        for bus in 0..=MAX_BUS {
            self.identify(bus)?;
            let header = self.config_read(bus, HEADER, 1)? & 0x7f;
            if header == 0 && bus != 0 {
                self.pcie_route(bus)?;
                return Ok(bus);
            }
            if header != 1 || bus == MAX_BUS {
                break;
            }
            numbers[usize::from(bus)] = self.config_read(bus, BUSES, 4)?;
            // Every bridge down to here has to pass requests for the next bus on.
            for (i, number) in (0..=bus).zip(&mut numbers) {
                let next = u32::from(i + 1);
                if *number >> 8 & 0xff == next && *number >> 16 & 0xff > u32::from(bus) {
                    continue;
                }
                *number = *number & 0xff00_0000 | u32::from(MAX_BUS) << 16 | next << 8;
                self.config_write(i, BUSES, *number, 4)?;
            }
        }
        Err(Error::NoDevice)
    }

    /// Sizes, flags and addresses of the BARs of function 0. Turns decoding and bus mastering off for a moment and
    /// restores all registers. If a BAR can't be restored, they stay off.
    pub fn pcie_bars(&mut self, bus: u8) -> Result<[Bar; 6]> {
        let command = self.config_read(bus, COMMAND, 2)?;
        let mut saved = [0; 6];
        for (register, value) in (BAR0..).step_by(4).zip(&mut saved) {
            *value = self.config_read(bus, register, 4)?;
        }
        let bars = self.config_write(bus, COMMAND, command & !7, 2).and_then(|()| self.size_bars(bus, &saved));
        // Always restore all words, including the upper half of 64-bit BARs.
        let mut restored = Ok(());
        for (register, value) in (BAR0..).step_by(4).zip(saved) {
            restored = restored.and(self.config_write(bus, register, value, 4));
        }
        // With a BAR that was not restored the device must not decode.
        let command = if restored.is_ok() { command } else { command & !7 };
        restored = restored.and(self.config_write(bus, COMMAND, command, 2));
        bars.and_then(|bars| restored.map(|()| bars))
    }

    fn size_bars(&mut self, bus: u8, saved: &[u32; 6]) -> Result<[Bar; 6]> {
        let mut bars = [Bar::default(); 6];
        let mut index = 0;
        while index < 6 {
            let low = if saved[index] & 1 != 0 { 3 } else { 15 };
            let bar = &mut bars[index];
            *bar = Bar { index: index as u8, flags: saved[index] & low, ..Bar::default() };
            let wide = bar.is_64bit();
            if wide && index == 5 {
                return Err(Error::Protocol);
            }
            let register = BAR0 + 4 * index as u32;
            self.config_write(bus, register, u32::MAX, 4)?;
            if wide {
                self.config_write(bus, register + 4, u32::MAX, 4)?;
            }
            let mut mask = u64::from(self.config_read(bus, register, 4)? & !low);
            if wide {
                mask |= u64::from(self.config_read(bus, register + 4, 4)?) << 32;
            }
            if mask != 0 {
                if bar.is_io() {
                    mask |= 0xffff_0000; // a device may decode 16 bits only
                }
                let size = mask.wrapping_neg() & if wide { u64::MAX } else { u64::from(u32::MAX) };
                if !size.is_power_of_two() {
                    return Err(Error::Protocol);
                }
                bar.size = size;
                bar.address = u64::from(saved[index] & !low);
                if wide {
                    bar.address |= u64::from(saved[index + 1]) << 32;
                }
            }
            index += if wide { 2 } else { 1 };
        }
        Ok(bars)
    }

    /// Give the memory BARs addresses from `memory` and `prefetch` upward and turn memory decoding on, bus mastering
    /// off. I/O BARs get no address.
    pub fn pcie_assign(&mut self, bus: u8, bars: &mut [Bar; 6], mut memory: u64, mut prefetch: u64) -> Result<()> {
        let command = self.config_read(bus, COMMAND, 2)?;
        self.config_write(bus, COMMAND, command & !7, 2)?;
        let mut index = 0;
        while index < 6 {
            let bar = &mut bars[index];
            let wide = bar.flags & 6 == 4;
            if bar.is_memory() {
                let (next, end) =
                    if wide && bar.flags & 8 != 0 { (&mut prefetch, PREFETCH_END) } else { (&mut memory, MMIO_END) };
                // After an error the device decodes nothing until a new assignment.
                if wide && index == 5 || bar.flags & !15 != 0 {
                    return Err(Error::InvalidArgument);
                }
                if bar.size < 16 || !bar.size.is_power_of_two() {
                    return Err(Error::OutOfRange);
                }
                let base = next.checked_next_multiple_of(bar.size).ok_or(Error::OutOfRange)?;
                if base > end || bar.size > end - base {
                    return Err(Error::OutOfRange);
                }
                let register = BAR0 + 4 * index as u32;
                self.config_write(bus, register, base as u32 | bar.flags, 4)?;
                if wide {
                    self.config_write(bus, register + 4, (base >> 32) as u32, 4)?;
                }
                bar.address = base;
                *next = base + bar.size;
            }
            index += if wide && bar.is_memory() { 2 } else { 1 };
        }
        self.config_write(bus, COMMAND, command & !5 | 2, 2)
    }

    /// Let the device send its own reads and writes, or stop it. All it can reach is the memory of the dock, not that
    /// of the host.
    pub fn pcie_master(&mut self, bus: u8, on: bool) -> Result<()> {
        let command = self.config_read(bus, COMMAND, 2)?;
        self.config_write(bus, COMMAND, if on { command | 4 } else { command & !4 }, 2)
    }

    /// Offset of a capability in the first 256 bytes of config space.
    pub fn pcie_capability(&mut self, bus: u8, id: u32) -> Result<u32> {
        if self.config_read(bus, 6, 2)? & 16 == 0 {
            return Err(Error::NotFound);
        }
        let first = self.config_read(bus, 0x34, 1)? & 0xfc;
        self.walk(bus, first, 0x40, |head| (head & 0xff == id, head >> 8 & 0xfc))
    }

    /// Offset of an extended capability, from 0x100 on.
    pub fn pcie_extended_capability(&mut self, bus: u8, id: u32) -> Result<u32> {
        self.walk(bus, 0x100, 0x100, |head| (head & 0xffff == id, head >> 20 & 0xffc))
    }

    fn walk(&mut self, bus: u8, first: u32, lowest: u32, look: impl Fn(u32) -> (bool, u32)) -> Result<u32> {
        let mut seen = [false; 1024];
        let mut at = first;
        while at != 0 {
            if at < lowest || std::mem::replace(&mut seen[at as usize / 4], true) {
                return Err(Error::Protocol);
            }
            let head = self.config_read(bus, at, 4)?;
            if head == 0 || head == u32::MAX {
                break;
            }
            let (found, next) = look(head);
            if found {
                return Ok(at);
            }
            at = next;
        }
        Err(Error::NotFound)
    }
}
