// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::bridge::{BULK_IN, Transfers, complete};
use crate::{Bridge, Error, HALF, Result, SECTOR, SLOT, SRAM_SIZE, SYS_XDATA, Ticket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A bulk read that waits for the device. Give it back to [`Bridge::sram_read_finish`] or
/// [`Bridge::sram_read_cancel`].
#[derive(Debug)]
#[must_use = "the dock stays armed until the read is finished"]
pub struct BulkRead {
    ticket: Ticket,
    size: usize,
    /// Different for every read of every session.
    number: u64,
}

/// Whole sectors from the start of a slot, at most one half.
fn check_part(offset: usize, size: usize) -> Result<()> {
    let fits = offset.is_multiple_of(SLOT)
        && (1..=HALF).contains(&size)
        && size.is_multiple_of(SECTOR)
        && offset < SRAM_SIZE
        && size <= SRAM_SIZE - offset;
    if fits { Ok(()) } else { Err(Error::InvalidArgument) }
}

impl Bridge {
    /// Arm a bulk transfer between USB and a part of the buffer that [`check_part`] has let through.
    pub(crate) fn arm(&mut self, to_host: bool, offset: usize, size: usize) -> Result<()> {
        let direction = if to_host { 0x8000 } else { 0 };
        let slots = size.div_ceil(SLOT);
        self.control_out(0xf2, (size / SECTOR) as u16 | direction, ((offset / SLOT) | (slots << 8)) as u16, &[])
    }

    pub(crate) fn check_transfers(&self) -> Result<()> {
        if self.transfers == Transfers::All { self.check_waiting() } else { Err(Error::Stopped) }
    }

    /// Fill the buffer. `offset` is a multiple of [`SLOT`], the size a multiple of [`SECTOR`] and at most [`HALF`].
    pub fn sram_write(&mut self, offset: usize, data: &[u8]) -> Result<()> {
        check_part(offset, data.len())?;
        self.check_transfers()?;
        // A failed transfer can stay armed in the dock, so this session takes no other.
        self.arm(false, offset, data.len()).and_then(|()| self.bulk_out(data)).map_err(|e| self.stop(e))
    }

    /// Arm a bulk read of `size` bytes. The device then writes the data into the buffer and a zero word to
    /// [`CQ_BASE`](crate::CQ_BASE) + 12, which sends the data to the host.
    ///
    /// The data goes through the first half of the buffer, so `offset + size` is at most [`HALF`]. On a real dock a read
    /// at [`HALF`] did not end when the device wrote the word, and the dock had to be switched off and on. Offset 0 is the
    /// one that was tried. Writes work in both halves.
    ///
    /// Until the read is finished or canceled, every other bulk transfer and every stream from the device ends in
    /// [`Error::Busy`], and nothing is sent. [`write`](Self::write) still works, for the registers that start the device.
    /// Don't use it once the device can end the read: whether the dock keeps the two apart is not known.
    pub fn sram_read_start(&mut self, offset: usize, size: usize) -> Result<BulkRead> {
        if size > HALF {
            return Err(Error::InvalidArgument);
        }
        self.check_transfers()?;
        check_part(offset, size)?;
        if offset + size > HALF {
            return Err(Error::InvalidArgument);
        }
        let limit = self.timeout();
        self.arm(true, offset, size)
            .and_then(|()| self.io.submit_in(BULK_IN, size, limit))
            .map(|ticket| {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let number = NEXT.fetch_add(1, Ordering::Relaxed);
                self.waiting = Some(number);
                BulkRead { ticket, size, number }
            })
            .map_err(|e| self.stop(e))
    }

    /// Wait for the data of a bulk read. The time limit runs from here on. `data` has the size of the start;
    /// with any other the read is canceled and [`Error::Io`] comes back.
    ///
    /// [`Error::InvalidArgument`] if the read belongs to another session. That one then stays busy until it is closed.
    pub fn sram_read_finish(&mut self, read: BulkRead, data: &mut [u8]) -> Result<()> {
        if self.waiting != Some(read.number) {
            return Err(Error::InvalidArgument);
        }
        if read.size != data.len() {
            self.sram_read_cancel(read);
            return Err(Error::Io);
        }
        self.waiting = None;
        let limit = self.timeout();
        self.io.finish_in(read.ticket, data, limit).and_then(|n| complete(n, data.len())).map_err(|e| self.stop(e))
    }

    /// Give a bulk read up, for example because the device reports an error. The dock stays armed, so the session
    /// takes no other bulk transfer after it. Does nothing if the read belongs to another session.
    pub fn sram_read_cancel(&mut self, read: BulkRead) {
        if self.waiting != Some(read.number) {
            return;
        }
        self.waiting = None;
        self.io.cancel_in(read.ticket);
        self.transfers = Transfers::None;
    }

    /// Wait until the word at [`SYS_BASE`](crate::SYS_BASE) + 0x800, which the device writes, is `expected`.
    pub fn fence_wait(&mut self, expected: u32, timeout: Duration) -> Result<()> {
        let Ok(ms @ 1..=60_000) = u32::try_from(timeout.as_millis()) else {
            return Err(Error::InvalidArgument);
        };
        self.poll(ms, |b| {
            let mut word = [0; 4];
            b.xdata_read(0, SYS_XDATA + 0x800, &mut word)?;
            Ok((u32::from_le_bytes(word) == expected).then_some(()))
        })
    }
}
