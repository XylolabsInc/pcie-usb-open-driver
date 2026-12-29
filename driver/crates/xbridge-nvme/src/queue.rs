// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::{Command, Error, Result};
use std::time::{Duration, Instant};
use xbridge::{Device, SECTOR};

/// Entries of every completion queue.
pub(crate) const COMPLETIONS: u32 = 2;
const DOORBELLS: u64 = 0x1000;
/// For a command to complete.
const LIMIT: Duration = Duration::from_secs(10);
const ENTRY: usize = 16;

/// Where the host reaches a queue.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    /// Offset of the commands in the buffer.
    pub(crate) commands: usize,
    /// Address of the completions in the memory of the dock's processor.
    pub(crate) completions: u16,
}

/// A submission queue and its completion queue with two entries, so one command runs at a time.
#[derive(Debug)]
pub(crate) struct Queue {
    number: u64,
    entries: u32,
    place: Place,
    /// Copy of the submission queue; the host can only write a whole sector.
    commands: [u8; SECTOR],
    /// The entry the controller takes next.
    next: u32,
    /// Commands put so far, for their numbers.
    put: u16,
    /// Number of the command that runs.
    running: u16,
    /// Commands completed so far.
    completed: u32,
    /// A command got no answer.
    stopped: bool,
}

impl Queue {
    pub(crate) fn new(number: u64, entries: u32, place: Place) -> Self {
        debug_assert!(entries as usize * Command::SIZE <= SECTOR);
        let commands = [0; SECTOR];
        Self { number, entries, place, commands, next: 0, put: 0, running: 0, completed: 0, stopped: false }
    }

    pub(crate) fn entries(&self) -> u32 {
        self.entries
    }

    /// Clear the completions, so that no old phase bit is taken for a new one.
    pub(crate) fn clear(&self, device: &mut Device) -> Result<()> {
        let zero = [0; ENTRY * COMPLETIONS as usize];
        Ok(device.bridge().xdata_write(0, self.place.completions, &zero)?)
    }

    /// How many commands it takes until one completes in the first entry with its phase bit set, which is what sends
    /// an armed bulk read on its way. The bit changes with every round through the two entries, so that is every fourth.
    pub(crate) fn until_trigger(&self) -> u32 {
        (4 - self.completed % 4) % 4 + 1
    }

    /// Put in the commands that run next. Those left over from a round that failed must never run, so they go.
    pub(crate) fn put(&mut self, commands: &[Command]) {
        debug_assert!(commands.len() < self.entries as usize);
        let mut entry = self.next;
        for command in commands {
            self.put = self.put.wrapping_add(1);
            let at = entry as usize * Command::SIZE;
            self.commands[at..at + Command::SIZE].copy_from_slice(&command.number(self.put).0);
            entry = (entry + 1) % self.entries;
        }
    }

    /// While a command without an answer may still run, its data in the buffer must stay as it is.
    pub(crate) fn check(&self) -> Result<()> {
        if self.stopped { Err(Error::Stopped) } else { Ok(()) }
    }

    /// Bring the commands into the buffer of the dock.
    pub(crate) fn publish(&mut self, device: &mut Device) -> Result<()> {
        self.check()?;
        Ok(device.bridge().sram_write(self.place.commands, &self.commands)?)
    }

    /// Start the next command.
    pub(crate) fn ring(&mut self, device: &mut Device, stride: u64) -> Result<()> {
        let at = self.next as usize * Command::SIZE;
        self.running = u16::from_le_bytes([self.commands[at + 2], self.commands[at + 3]]);
        self.next = (self.next + 1) % self.entries;
        self.stopped = true;
        Ok(device.write32(0, DOORBELLS + 2 * self.number * stride, self.next)?)
    }

    /// The entry for the next completion: queue in word 5, command in word 6, status and phase bit in word 7.
    fn entry(&self, device: &mut Device) -> Result<[u16; ENTRY / 2]> {
        let mut entries = [0; ENTRY * COMPLETIONS as usize];
        device.bridge().xdata_read(0, self.place.completions, &mut entries)?;
        let entry = &entries[(self.completed % COMPLETIONS) as usize * ENTRY..];
        Ok(std::array::from_fn(|i| u16::from_le_bytes([entry[2 * i], entry[2 * i + 1]])))
    }

    /// The status of the command that runs, or None if it is not through.
    fn look(&self, device: &mut Device) -> Result<Option<u16>> {
        let phase = (self.completed / COMPLETIONS + 1) as u16 & 1;
        if self.entry(device)?[7] & 1 != phase {
            return Ok(None);
        }
        // The first look may have come while the controller was writing the entry.
        let entry = self.entry(device)?;
        if entry[7] & 1 != phase || (u64::from(entry[5]), entry[6]) != (self.number, self.running) {
            return Err(Error::WrongCompletion);
        }
        Ok(Some(entry[7] >> 1 & 0x7ff))
    }

    /// Wait for the command and hand its entry back to the controller.
    pub(crate) fn wait(&mut self, device: &mut Device, stride: u64) -> Result<()> {
        let end = Instant::now() + LIMIT;
        let status = loop {
            if let Some(status) = self.look(device)? {
                break status;
            }
            if Instant::now() > end {
                return Err(Error::Timeout("no completion"));
            }
            std::thread::sleep(Duration::from_micros(100));
        };
        self.completed = (self.completed + 1) % 4;
        device.write32(0, DOORBELLS + (2 * self.number + 1) * stride, self.completed % COMPLETIONS)?;
        self.stopped = false;
        if status == 0 { Ok(()) } else { Err(Error::Status(status)) }
    }

    /// Status of the command that runs, without waiting for it.
    pub(crate) fn failure(&self, device: &mut Device) -> Option<Error> {
        self.look(device).ok().flatten().filter(|&status| status != 0).map(Error::Status)
    }
}
