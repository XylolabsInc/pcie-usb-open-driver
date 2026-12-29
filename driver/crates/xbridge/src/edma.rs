// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Copies with a DesignWare eDMA inside the device, version 0 with the unrolled register map. Linux has it in
//! drivers/dma/dw-edma.
use crate::bridge::{BULK_IN, Transfers, complete};
use crate::{Bridge, CQ_BASE, Error, HALF, Result, SECTOR, SRAM_BASE};

const LIST: u64 = 72;
/// The last sector of each half stays free.
const PAYLOAD: usize = HALF - SECTOR;

/// What the device writes to end a bulk read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trigger {
    /// A zero word at [`CQ_BASE`] + 12.
    #[default]
    Dword,
    /// An NVMe completion entry with its phase bit at [`CQ_BASE`].
    NvmePhase,
}

/// Where a DesignWare eDMA and its descriptor list are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaConfig {
    /// PCIe address of the eDMA registers.
    pub registers: u64,
    /// Size of that register window, at least 0xa00.
    pub register_bytes: u64,
    /// PCIe address of a window into device memory, for the descriptor list.
    pub lists_bar: u64,
    /// The same place as the device sees it.
    pub lists_device: u64,
    /// Size of the window. The list takes its first 72 bytes.
    pub lists_bytes: u64,
    /// 512 bytes in the window behind the list, reserved for the trigger.
    pub scratch_device: u64,
    /// What ends a bulk read.
    pub trigger: Trigger,
    /// eDMA channel, 0 to 3.
    pub channel: u32,
}

impl DmaConfig {
    fn is_valid(&self) -> bool {
        let sector = SECTOR as u64;
        self.channel < 4
            && (self.registers | self.lists_bar | self.lists_device).is_multiple_of(4)
            && self.scratch_device.is_multiple_of(16)
            && self.register_bytes >= 0xa00
            && self.registers.checked_add(self.register_bytes).is_some()
            && self.lists_bytes >= LIST + 8 + sector
            && self.lists_bar.checked_add(self.lists_bytes).is_some()
            && self.lists_device.checked_add(self.lists_bytes).is_some()
            && self.scratch_device >= self.lists_device + LIST
            && self.scratch_device - self.lists_device <= self.lists_bytes - sector
    }

    /// Registers of the channel that reads from the buffer, or of the one that writes to it.
    fn channel_registers(&self, read: bool) -> u64 {
        self.registers + if read { 0x300 } else { 0x200 } + u64::from(self.channel) * 0x200
    }

    fn doorbell(&self, read: bool) -> u64 {
        self.registers + if read { 0x30 } else { 0x10 }
    }
}

/// What a channel copies.
enum Job {
    Copy { source: u64, destination: u64, size: u32 },
    List,
}

impl Bridge {
    /// Set the eDMA up. Needs [`pcie_master`](Self::pcie_master) before the first copy.
    pub fn dma_configure(&mut self, config: &DmaConfig) -> Result<()> {
        if !config.is_valid() {
            return Err(Error::InvalidArgument);
        }
        if self.transfers != Transfers::All {
            return Err(Error::Stopped);
        }
        self.dma = None;
        let channel = 4 * u64::from(config.channel);
        let masks = [0x54, 0xa8, 0x58, 0xac].map(|register| (register, 0x00ff_00ff));
        let enables = [0x128 + channel, 0x168 + channel, 0xc, 0x2c].map(|register| (register, 1));
        for (register, value) in masks.into_iter().chain(enables) {
            self.write32(config.registers + register, value).map_err(|e| self.stop(e))?;
        }
        self.dma = Some(*config);
        Ok(())
    }

    /// Copy from the host into device memory.
    pub fn dma_write(&mut self, device: u64, data: &[u8]) -> Result<()> {
        let Some(config) = self.dma_check(device, data.len())? else { return Ok(()) };
        let result = self.dma_to_device(&config, device, data);
        self.dma_end(&config, true, result)
    }

    /// Copy from device memory to the host.
    pub fn dma_read(&mut self, device: u64, data: &mut [u8]) -> Result<()> {
        let Some(config) = self.dma_check(device, data.len())? else { return Ok(()) };
        let result = self.dma_to_host(&config, device, data);
        self.dma_end(&config, false, result)
    }

    fn dma_check(&self, device: u64, size: usize) -> Result<Option<DmaConfig>> {
        let end = device.checked_add(size as u64).ok_or(Error::InvalidArgument)?;
        if size == 0 {
            return Ok(None);
        }
        if self.transfers != Transfers::All {
            return Err(Error::Stopped);
        }
        let config = self.dma.ok_or(Error::NotConfigured)?;
        let scratch = config.scratch_device;
        if device < scratch + SECTOR as u64 && scratch < end {
            return Err(Error::InvalidArgument);
        }
        Ok(Some(config))
    }

    fn dma_end(&mut self, config: &DmaConfig, read: bool, result: Result<()>) -> Result<()> {
        result.map_err(|error| {
            // The channel may still run after the stop, so nothing is reused before a new open.
            let _ = self.write32(config.doorbell(read), 0x8000_0000 | config.channel);
            self.stop(error)
        })
    }

    fn dma_to_device(&mut self, config: &DmaConfig, device: u64, data: &[u8]) -> Result<()> {
        let mut padded = Vec::new();
        let mut active = false;
        let mut address = device;
        for (part, slot) in data.chunks(PAYLOAD).zip([0, HALF].into_iter().cycle()) {
            // The eDMA moves the exact size; only the USB transfer is padded. It fills this half while the device
            // still reads the other one.
            if part.len().is_multiple_of(SECTOR) {
                self.sram_write(slot, part)?;
            } else {
                padded.clear();
                padded.extend_from_slice(part);
                padded.resize(part.len().next_multiple_of(SECTOR), 0);
                self.sram_write(slot, &padded)?;
            }
            if active {
                self.dma_wait(config, true)?;
            }
            let source = SRAM_BASE + slot as u64;
            self.dma_start(config, true, Job::Copy { source, destination: address, size: part.len() as u32 })?;
            active = true;
            address += part.len() as u64;
        }
        self.dma_wait(config, true)
    }

    fn dma_to_host(&mut self, config: &DmaConfig, device: u64, data: &mut [u8]) -> Result<()> {
        let mut padded = Vec::new();
        let mut address = device;
        for (part, slot) in data.chunks_mut(PAYLOAD).zip([0, HALF].into_iter().cycle()) {
            let wire = part.len().next_multiple_of(SECTOR);
            // Data, then trigger; the third descriptor has the other cycle bit and ends the list. No interrupts.
            let mut trigger = [0; 16];
            let (trigger_size, trigger_target) = match config.trigger {
                Trigger::Dword => (4, CQ_BASE + 12),
                Trigger::NvmePhase => {
                    trigger[14] = 1;
                    (16, CQ_BASE)
                }
            };
            let mut list = [0; LIST as usize];
            descriptor(&mut list[..24], part.len() as u32, address, SRAM_BASE + slot as u64);
            descriptor(&mut list[24..48], trigger_size, config.scratch_device, trigger_target);
            self.write(config.lists_bar + (config.scratch_device - config.lists_device), &trigger)?;
            self.write(config.lists_bar, &list)?;
            self.arm(true, slot, wire)?;
            let limit = self.limit();
            let ticket = self.io.submit_in(BULK_IN, wire, limit)?;
            // The USB read has to wait before the device starts.
            if let Err(error) = self.dma_start(config, false, Job::List) {
                self.io.cancel_in(ticket);
                return Err(error);
            }
            if wire == part.len() {
                complete(self.io.finish_in(ticket, part, limit)?, wire)?;
                self.dma_wait(config, false)?;
            } else {
                padded.resize(wire, 0);
                complete(self.io.finish_in(ticket, &mut padded, limit)?, wire)?;
                self.dma_wait(config, false)?;
                part.copy_from_slice(&padded[..part.len()]);
            }
            address += part.len() as u64;
        }
        Ok(())
    }

    fn dma_start(&mut self, config: &DmaConfig, read: bool, job: Job) -> Result<()> {
        let mut registers = [0; 36];
        match job {
            Job::Copy { source, destination, size } => {
                registers[8..12].copy_from_slice(&size.to_le_bytes());
                registers[12..20].copy_from_slice(&source.to_le_bytes());
                registers[20..28].copy_from_slice(&destination.to_le_bytes());
            }
            Job::List => {
                registers[..4].copy_from_slice(&0x300u32.to_le_bytes());
                registers[28..].copy_from_slice(&config.lists_device.to_le_bytes());
            }
        }
        self.write(config.channel_registers(read), &registers)?;
        self.write32(config.doorbell(read), config.channel)
    }

    fn dma_wait(&mut self, config: &DmaConfig, read: bool) -> Result<()> {
        self.poll(self.timeout, |b| {
            let mut registers = [0; 12];
            b.read(config.channel_registers(read), &mut registers)?;
            let word = |at: usize| u32::from_le_bytes(registers[at..at + 4].try_into().unwrap());
            let (control, left) = (word(0), word(8));
            if control == u32::MAX || left == u32::MAX {
                return Err(Error::NoDevice);
            }
            match control >> 5 & 3 {
                2 => Err(Error::Io),
                3 if left == 0 => Ok(Some(())),
                _ => Ok(None),
            }
        })
    }
}

fn descriptor(entry: &mut [u8], size: u32, source: u64, target: u64) {
    entry[0] = 1;
    entry[4..8].copy_from_slice(&size.to_le_bytes());
    entry[8..16].copy_from_slice(&source.to_le_bytes());
    entry[16..24].copy_from_slice(&target.to_le_bytes());
}
