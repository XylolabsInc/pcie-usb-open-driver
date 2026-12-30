// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::clock::{now, pause};
use crate::{DmaConfig, Error, LINK_UP, LTSSM, Result, Setup, Transport};
use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

pub(crate) const BULK_OUT: u8 = 0x02;
pub(crate) const BULK_IN: u8 = 0x81;
const TO_HOST: u8 = 0xc0;
const TO_DOCK: u8 = 0x40;
/// Not 0 while a transfer between USB and the buffer is active.
pub(crate) const ACTIVE: u16 = 0xc450;
/// Most bytes of one bulk transfer of a stream.
const STREAM: usize = 0x4_0000;

/// Speed of the USB connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum UsbSpeed {
    /// The transport does not say.
    #[default]
    Unknown,
    /// 1.5 Mb/s
    Low,
    /// 12 Mb/s
    Full,
    /// 480 Mb/s
    High,
    /// 5 Gb/s
    Super,
    /// 10 Gb/s
    SuperPlus,
    /// 20 Gb/s
    SuperPlusX2,
}

/// Type of a single PCIe packet, as in its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Packet {
    /// Config read on the bus of the root port.
    ConfigRead0 = 0x04,
    /// Config read on a bus further down.
    ConfigRead1 = 0x05,
    /// Config write on the bus of the root port.
    ConfigWrite0 = 0x44,
    /// Config write on a bus further down.
    ConfigWrite1 = 0x45,
    /// Memory read with a 64-bit address.
    MemoryRead = 0x20,
    /// Memory write with a 64-bit address.
    MemoryWrite = 0x60,
}

impl Packet {
    /// True for config and memory writes.
    pub fn writes(self) -> bool {
        self as u8 & 0x40 != 0
    }
}

/// Which transfers the session still takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transfers {
    All,
    /// After slot power: the buffer may still belong to a transfer from before.
    StreamsOnly,
    /// After an error.
    None,
}

/// A session with one dock.
///
/// All calls block. After an error of a stream or a bulk transfer the session returns [`Error::Stopped`] for every
/// further one: the dock may still wait for the failed transfer, and only switching it off and on is sure to end that.
/// Single packets and [`xdata_read`](Self::xdata_read) go on working.
pub struct Bridge {
    pub(crate) io: Box<dyn Transport>,
    pub(crate) timeout: u32,
    usb2: bool,
    speed: UsbSpeed,
    product: String,
    pub(crate) transfers: Transfers,
    pub(crate) dma: Option<DmaConfig>,
    /// The bulk read that waits for the device.
    pub(crate) waiting: Option<u64>,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("product", &self.product)
            .field("speed", &self.speed)
            .field("timeout", &self.timeout)
            .field("transfers", &self.transfers)
            .finish_non_exhaustive()
    }
}

impl Bridge {
    /// Start a session on a transport of your own or on the software model. On USB 2, control requests carry at most
    /// 64 bytes.
    pub fn with_transport(io: impl Transport + 'static, usb2: bool) -> Self {
        Self {
            io: Box::new(io),
            timeout: 1000,
            usb2,
            speed: UsbSpeed::Unknown,
            product: "injected transport".into(),
            transfers: Transfers::All,
            dma: None,
            waiting: None,
        }
    }

    #[cfg(feature = "usb")]
    pub(crate) fn describe(&mut self, product: String, speed: UsbSpeed) {
        self.product = product;
        self.speed = speed;
    }

    /// USB product string of the dock.
    pub fn product(&self) -> &str {
        &self.product
    }

    /// Speed of the USB connection.
    pub fn speed(&self) -> UsbSpeed {
        self.speed
    }

    /// Time limit of each request, 1 ms to 60 s. A new session has 1 s.
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        match u32::try_from(timeout.as_millis()) {
            Ok(ms @ 1..=60_000) => self.timeout = ms,
            _ => return Err(Error::InvalidArgument),
        }
        Ok(())
    }

    /// Time limit of each request.
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout.into())
    }

    /// Run `f` with a shorter or longer time limit.
    pub(crate) fn with_limit<T>(&mut self, ms: u32, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.timeout, ms);
        let result = f(self);
        self.timeout = saved;
        result
    }

    /// Call `f` until it returns something or the time is up. Each request of `f` gets at most what is left of it.
    pub(crate) fn poll<T>(&mut self, ms: u32, mut f: impl FnMut(&mut Self) -> Result<Option<T>>) -> Result<T> {
        let end = now() + u64::from(ms);
        loop {
            let left = end.saturating_sub(now()) as u32;
            if left == 0 {
                return Err(Error::Timeout);
            }
            if let Some(value) = self.with_limit(left.min(self.timeout), &mut f)? {
                return Ok(value);
            }
            pause();
        }
    }

    pub(crate) fn control_in(&mut self, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<()> {
        let setup = Setup { kind: TO_HOST, request, value, index };
        let n = self.io.control_in(setup, data, self.timeout())?;
        complete(n, data.len())
    }

    pub(crate) fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        let setup = Setup { kind: TO_DOCK, request, value, index };
        let n = self.io.control_out(setup, data, self.timeout())?;
        complete(n, data.len())
    }

    /// Read the memory of the dock's processor.
    pub fn xdata_read(&mut self, bank: u8, address: u16, data: &mut [u8]) -> Result<()> {
        if data.len() > 0x1_0000 - usize::from(address) {
            return Err(Error::InvalidArgument);
        }
        let most = if self.usb2 { 64 } else { 512 };
        for (i, part) in data.chunks_mut(most).enumerate() {
            self.control_in(0xe4, address + (i * most) as u16, u16::from(bank) << 8, part)?;
        }
        Ok(())
    }

    /// Write the memory of the dock's processor, one request per byte.
    pub fn xdata_write(&mut self, bank: u8, address: u16, data: &[u8]) -> Result<()> {
        if data.len() > 0x1_0000 - usize::from(address) {
            return Err(Error::InvalidArgument);
        }
        for (i, byte) in data.iter().enumerate() {
            self.control_out(0xe5, address + i as u16, u16::from_be_bytes([bank, *byte]), &[])?;
        }
        Ok(())
    }

    /// True if the PCIe link between dock and device is up.
    pub fn link_is_up(&mut self) -> Result<bool> {
        Ok(self.link_state()? == LINK_UP)
    }

    /// State of the link (LTSSM), [`LINK_UP`] when it is up.
    pub fn link_state(&mut self) -> Result<u8> {
        let mut state = [0];
        self.xdata_read(0, LTSSM, &mut state)?;
        Ok(state[0])
    }

    /// Switch the slot power on or off, which resets the device. Open a new session for bulk transfers after it.
    pub fn reset_slot(&mut self, on: bool) -> Result<()> {
        // Without a card the firmware answers only after two seconds.
        let ms = self.timeout.max(10_000);
        let result = self.with_limit(ms, |b| b.control_out(0xf3, on.into(), 0, &[]));
        // The device has lost its setup either way.
        self.dma = None;
        if self.transfers == Transfers::All {
            self.transfers = Transfers::StreamsOnly;
        }
        result
    }

    fn send(&mut self, kind: u8, enables: u8, mode: u16, address: u64, word: u32) -> Result<()> {
        let mut data = [0; 12];
        data[..8].copy_from_slice(&address.to_le_bytes());
        data[8..].copy_from_slice(&word.to_le_bytes());
        self.control_out(0xf0, u16::from_be_bytes([enables, kind]), mode, &data)
    }

    /// Send one packet of 1 to 4 bytes that stay inside an aligned word. `value` goes to the device with a write; a
    /// read returns the answer.
    ///
    /// Reads and config writes wait for the answer: [`Error::Protocol`] if the device refuses, [`Error::Retry`] if it
    /// is still starting. Memory writes have no answer.
    pub fn packet(&mut self, packet: Packet, address: u64, value: u32, size: usize) -> Result<u32> {
        let offset = (address & 3) as usize;
        if !(1..=4).contains(&size) || offset + size > 4 {
            return Err(Error::InvalidArgument);
        }
        let shift = 8 * offset;
        let enables = ((1 << size) - 1) << offset;
        let word = if packet.writes() { value << shift } else { 0 };
        self.send(packet as u8, enables, 0, address & !3, word)?;
        if packet == Packet::MemoryWrite {
            return Ok(value);
        }
        let mut answer = [0; 8];
        self.control_in(0xf0, 0, 0, &mut answer)?;
        let [a, b, c, d, status, _, _, firmware] = answer;
        match (firmware, status >> 5) {
            (0, 0) => {}
            (0, 2) => return Err(Error::Retry),
            (0, _) => return Err(Error::Protocol),
            (0xff, _) => return Err(Error::Timeout),
            _ => return Err(Error::Io),
        }
        if packet.writes() {
            return Ok(value);
        }
        Ok((u32::from_le_bytes([a, b, c, d]) >> shift) & (u32::MAX >> (32 - 8 * size)))
    }

    /// One 4-byte read from memory. An address that does not answer ends in an error.
    pub fn read32(&mut self, address: u64) -> Result<u32> {
        self.packet(Packet::MemoryRead, address, 0, 4)
    }

    /// One 4-byte write to memory. PCIe has no answer to it, so a wrong address looks like a success.
    pub fn write32(&mut self, address: u64, value: u32) -> Result<()> {
        self.packet(Packet::MemoryWrite, address, value, 4).map(drop)
    }

    /// End a stream that is still armed. A stream of no words does that and sends nothing to the device.
    pub(crate) fn cancel_stream(&mut self) -> Result<()> {
        self.send(Packet::MemoryWrite as u8, 15, 1, 0, 0)
    }

    /// Clear what a program that ended in the middle of a stream has left in the dock: the stream itself, and a packet
    /// for the host that would come first in the next read. [`open`](Self::open) does it, a session on a transport of
    /// your own does not. The transport needs [`Transport::set_interface`] for it.
    ///
    /// Fails with [`Error::Io`] and clears nothing if a transfer between USB and the buffer is still active. Only
    /// switching the dock off and on ends that one. After any error the session takes no more transfers.
    pub fn take_over(&mut self) -> Result<()> {
        if self.waiting.is_some() {
            return Err(Error::Busy);
        }
        self.clear_leftovers().map_err(|e| self.stop(e))
    }

    fn clear_leftovers(&mut self) -> Result<()> {
        let mut active = [0];
        self.xdata_read(0, ACTIVE, &mut active)?;
        if active[0] != 0 {
            return Err(Error::Io);
        }
        self.cancel_stream()?;
        // SET_INTERFACE resets the PCIe bridge too if a transfer is active.
        self.xdata_read(0, ACTIVE, &mut active)?;
        if active[0] != 0 {
            return Err(Error::Io);
        }
        // Both sides count the packets of an endpoint. Setting only the dock's count back makes the next read hang, and an
        // old packet would stay.
        self.io.set_interface()
    }

    /// Write a new random value to 1 KiB of device memory at `address` and read it back. If anything else comes, such as a
    /// packet from an earlier read, the result is [`Error::Protocol`] and the session takes no more transfers. A driver
    /// calls it once when it starts, with an address that answers and whose content nobody needs.
    pub fn check_reads(&mut self, address: u64) -> Result<()> {
        let random = RandomState::new();
        let value: Vec<u8> = (0..128u32).flat_map(|i| random.hash_one(i).to_le_bytes()).collect();
        self.write(address, &value)?;
        let mut back = [0; 1024];
        self.read(address, &mut back)?;
        if back == *value { Ok(()) } else { Err(self.stop(Error::Protocol)) }
    }

    /// Take no more streams and bulk transfers in this session. For a driver whose device may still read or write the
    /// buffer and cannot be stopped, so that nobody puts other data there.
    pub fn stop_transfers(&mut self) {
        self.transfers = Transfers::None;
    }

    fn check_stream(&self, address: u64, size: usize) -> Result<()> {
        if address % 4 != 0 || !size.is_multiple_of(4) || address.checked_add(size as u64).is_none() {
            return Err(Error::InvalidArgument);
        }
        // A failed bulk transfer can still be armed on the endpoint that streams use too.
        if self.transfers == Transfers::None { Err(Error::Stopped) } else { Ok(()) }
    }

    /// The dock takes no other transfer while a bulk read waits.
    pub(crate) fn check_waiting(&self) -> Result<()> {
        if self.waiting.is_some() { Err(Error::Busy) } else { Ok(()) }
    }

    fn end_stream(&mut self, result: Result<()>) -> Result<()> {
        if result.is_err() {
            // Otherwise the next bulk write could go to the old address.
            let _ = self.cancel_stream();
            self.transfers = Transfers::None;
        }
        result
    }

    /// Read memory as a stream of 4-byte packets. An address that never answers can hang the dock: try
    /// [`read32`](Self::read32) on it first.
    pub fn read(&mut self, address: u64, data: &mut [u8]) -> Result<()> {
        self.check_stream(address, data.len())?;
        // The data would end up in the read that waits.
        self.check_waiting()?;
        let mut at = address;
        let result = data.chunks_mut(STREAM).try_for_each(|part| {
            self.send(Packet::MemoryRead as u8, 15, 2, at, (part.len() / 4) as u32)?;
            at += part.len() as u64;
            let n = self.io.bulk_in(BULK_IN, part, self.timeout())?;
            complete(n, part.len())
        });
        self.end_stream(result)
    }

    /// Write memory as a stream of 4-byte packets.
    pub fn write(&mut self, address: u64, data: &[u8]) -> Result<()> {
        self.check_stream(address, data.len())?;
        let mut at = address;
        let result = data.chunks(STREAM).try_for_each(|part| {
            self.send(Packet::MemoryWrite as u8, 15, 1, at, (part.len() / 4) as u32)?;
            at += part.len() as u64;
            self.bulk_out(part)
        });
        self.end_stream(result)
    }

    pub(crate) fn bulk_out(&mut self, data: &[u8]) -> Result<()> {
        let n = self.io.bulk_out(BULK_OUT, data, self.timeout())?;
        complete(n, data.len())
    }

    /// Remember that a transfer failed.
    pub(crate) fn stop(&mut self, error: Error) -> Error {
        self.transfers = Transfers::None;
        error
    }
}

/// A transfer that moved less than it should is an error.
pub(crate) fn complete(actual: usize, wanted: usize) -> Result<()> {
    if actual == wanted { Ok(()) } else { Err(Error::Io) }
}
