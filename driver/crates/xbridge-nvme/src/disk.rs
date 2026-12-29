// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::{Command, Error, Namespace, Nvme, PAGE, PAGES, Queue, Result};
use xbridge::{HALF, SRAM_BASE};

/// The data goes through the upper half of the buffer.
const DATA: usize = HALF;
pub(crate) const DATA_BASE: u64 = SRAM_BASE + DATA as u64;
/// Most commands for one filling of the half. More would not fit into the submission queue.
const ROUND: usize = 4;

/// A namespace that is open for reading, and for writing if the program says so.
#[derive(Debug)]
pub struct Disk<'n, 'd> {
    nvme: &'n mut Nvme<'d>,
    namespace: Namespace,
    writable: bool,
}

impl<'n, 'd> Disk<'n, 'd> {
    pub(crate) fn new(nvme: &'n mut Nvme<'d>, namespace: Namespace) -> Self {
        Self { nvme, namespace, writable: false }
    }

    /// Size and format.
    pub fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    /// Bytes in a block.
    pub fn block_size(&self) -> usize {
        self.namespace.block_size
    }

    /// Let [`write`](Self::write) through. It overwrites what is on the disk.
    pub fn allow_writes(&mut self) {
        self.writable = true;
    }

    fn check(&self, first: u64, size: usize) -> Result<()> {
        let blocks = (size / self.block_size()) as u64;
        let inside = first.checked_add(blocks).is_some_and(|end| end <= self.namespace.blocks);
        if inside && size.is_multiple_of(self.block_size()) { Ok(()) } else { Err(Error::InvalidRange) }
    }

    /// Most bytes of one command.
    fn largest(&self) -> usize {
        self.nvme.identity.largest_transfer.unwrap_or(HALF).min(HALF)
    }

    /// The command for `blocks` blocks at `offset` in the half.
    fn command(&self, write: bool, first: u64, offset: usize, blocks: usize) -> Command {
        let number = self.namespace.number;
        let command = if write { Command::write } else { Command::read }(number, first, blocks as u32);
        let end = offset + blocks * self.block_size();
        let next = offset / PAGE + 1;
        // One page, two pages, or a list of all behind the first one.
        let others = match end.div_ceil(PAGE) - next {
            0 => 0,
            1 => DATA_BASE + (next * PAGE) as u64,
            _ => SRAM_BASE + (PAGES + 8 * next) as u64,
        };
        command.data(DATA_BASE + offset as u64, others)
    }

    fn queue(&mut self) -> &mut Queue {
        self.nvme.transfers.as_mut().expect("Nvme::disk creates it")
    }

    /// Run the next command that is in the queue.
    fn run(&mut self) -> Result<()> {
        let Nvme { device, transfers, stride, .. } = &mut *self.nvme;
        let queue = transfers.as_mut().expect("Nvme::disk creates it");
        queue.ring(device, *stride)?;
        queue.wait(device, *stride)
    }

    fn publish(&mut self, commands: &[Command]) -> Result<()> {
        let Nvme { device, transfers, .. } = &mut *self.nvme;
        let queue = transfers.as_mut().expect("Nvme::disk creates it");
        queue.put(commands);
        queue.publish(device)
    }

    /// Read whole blocks from block `first` on.
    pub fn read(&mut self, first: u64, data: &mut [u8]) -> Result<()> {
        self.check(first, data.len())?;
        let (mut first, mut rest) = (first, data);
        while !rest.is_empty() {
            // The last command of a round has to be the one that ends the bulk read.
            let commands = self.queue().until_trigger() as usize;
            let size = rest.len().min(HALF).min(commands * self.largest());
            let (part, others) = rest.split_at_mut(size);
            self.read_round(first, part, commands)?;
            first += (size / self.block_size()) as u64;
            rest = others;
        }
        Ok(())
    }

    fn read_round(&mut self, first: u64, data: &mut [u8], commands: usize) -> Result<()> {
        let blocks = data.len() / self.block_size();
        let mut start = 0;
        let mut round = Vec::with_capacity(ROUND);
        for left in (1..=commands).rev() {
            // With fewer blocks than commands, some read the first block again.
            let (at, count) = if start < blocks { (start, (blocks - start).div_ceil(left)) } else { (0, 1) };
            round.push(self.command(false, first + at as u64, at * self.block_size(), count));
            start += count;
        }
        self.publish(&round)?;
        for _ in 1..commands {
            self.run()?;
        }
        let Nvme { device, transfers, stride, .. } = &mut *self.nvme;
        let queue = transfers.as_mut().expect("Nvme::disk creates it");
        let read = device.bridge().sram_read_start(DATA, data.len())?;
        if let Err(error) = queue.ring(device, *stride) {
            device.bridge().sram_read_cancel(read);
            return Err(error);
        }
        if let Err(error) = device.bridge().sram_read_finish(read, data) {
            return Err(queue.failure(device).unwrap_or(error.into()));
        }
        queue.wait(device, *stride)
    }

    /// Write whole blocks from block `first` on. [`Error::ReadOnly`] before [`allow_writes`](Self::allow_writes).
    /// The data is safe after [`flush`](Self::flush).
    pub fn write(&mut self, first: u64, data: &[u8]) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.check(first, data.len())?;
        let largest = self.largest();
        let mut first = first;
        for part in data.chunks(HALF.min(ROUND * largest)) {
            self.queue().check()?;
            self.nvme.device.bridge().sram_write(DATA, part)?;
            let mut round = Vec::with_capacity(ROUND);
            for (piece, offset) in part.chunks(largest).zip((0..).step_by(largest)) {
                let blocks = piece.len() / self.block_size();
                round.push(self.command(true, first, offset, blocks));
                first += blocks as u64;
            }
            self.publish(&round)?;
            for _ in &round {
                self.run()?;
            }
        }
        Ok(())
    }

    /// Have the drive bring everything written so far to its medium.
    pub fn flush(&mut self) -> Result<()> {
        self.publish(&[Command::flush(self.namespace.number)])?;
        self.run()
    }
}
