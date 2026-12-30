// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Software model of a dock with the open firmware and of a PCIe device behind it.
//!
//! It answers the USB requests of the firmware and checks their order and ranges. It does not run the firmware, and its
//! timing says nothing about a real dock.
//!
//! ```
//! use xbridge::{Bridge, Device};
//! use xbridge_model::Model;
//!
//! let model = Model::new();
//! let mut device = Device::find(Bridge::with_transport(model.clone(), false))?;
//! device.setup()?;
//! device.write32(3, 0x10, 7)?;
//! assert_eq!(device.read32(3, 0x10)?, 7);
//! assert!(model.lock().errors.is_empty());
//! # Ok::<(), xbridge::Error>(())
//! ```
//! A model of your own device goes into the dock with [`Model::with_device`]:
//!
//! ```
//! use xbridge_model::{Card, CardInfo, Dock, Model, Options};
//!
//! #[derive(Debug)]
//! struct Register(u32);
//! impl Card for Register {
//!     fn read(&mut self, _: &mut Dock, _: usize, _: usize, _: usize) -> Result<Vec<u8>, String> {
//!         Ok(self.0.to_le_bytes().to_vec())
//!     }
//!     fn write(&mut self, _: &mut Dock, _: usize, _: usize, data: &[u8]) -> Result<(), String> {
//!         self.0 = u32::from_le_bytes(data.try_into().map_err(|_| "word required")?);
//!         Ok(())
//!     }
//! }
//! let info = CardInfo { identity: 0x5678_1234, class: 0, revision: 1, subsystem: 0,
//!     bar_sizes: [4096, 0, 0, 0, 0, 0], bar_flags: [0; 6], capabilities: vec![] };
//! let model = Model::with_device(Options::default(), info, Register(0));
//! assert_eq!(model.lock().card::<Register>().unwrap().0, 0);
//! ```
#![forbid(unsafe_code)]

mod dock;
mod nvme;

pub use dock::{Card, CardInfo, Dock, Event, Faults};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use xbridge::{Error, Result, Setup, Ticket, Transport, Trigger};

/// Where the modeled accelerator has its 8 MiB of memory.
pub const DRAM: u64 = 0x20_0000_0000;
/// The part of its memory that BAR0 shows, as the device sees it.
pub const LISTS: u64 = 0x4000_0000;

/// What a model is made of.
#[derive(Clone, Debug)]
pub struct Options {
    /// Take at most 64 bytes in a control request.
    pub usb2: bool,
    /// Size of the device's memory.
    pub dram_size: usize,
    /// What ends a bulk read.
    pub trigger: Trigger,
    /// PCIe bus of the device: 2 for a card in the slot of a UT3G, 4 behind one more switch.
    pub endpoint_bus: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self { usb2: false, dram_size: 8 << 20, trigger: Trigger::Dword, endpoint_bus: 4 }
    }
}

/// A modeled dock. Clones share it, so a test can keep one and look inside while a session uses the other.
#[derive(Clone, Debug)]
pub struct Model(Arc<Mutex<Dock>>);

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    /// A made-up accelerator, 1234:0001. BAR0 is a window into its memory, BAR2 has the registers of a DesignWare
    /// eDMA, BAR3 is 32 KiB of memory and BAR4 an I/O BAR.
    pub fn new() -> Self {
        Self::with_options(Options::default())
    }

    /// The accelerator with other options.
    pub fn with_options(options: Options) -> Self {
        Self(Arc::new(Mutex::new(Dock::accelerator(options))))
    }

    /// A dock with a device supplied by another crate.
    pub fn with_device(options: Options, info: CardInfo, device: impl Card + 'static) -> Self {
        Self(Arc::new(Mutex::new(Dock::external(options, info, Box::new(device)))))
    }

    /// An NVMe controller that knows one command, identify controller.
    pub fn nvme() -> Self {
        Self(Arc::new(Mutex::new(Dock::nvme(Options { endpoint_bus: 2, ..Options::default() }, None))))
    }

    /// An NVMe controller with one namespace of 512-byte blocks and one I/O queue pair. The size of `disk` is a
    /// multiple of 512.
    pub fn nvme_disk(disk: Vec<u8>) -> Self {
        let options = Options { endpoint_bus: 2, trigger: Trigger::NvmePhase, ..Options::default() };
        Self(Arc::new(Mutex::new(Dock::nvme(options, Some(disk)))))
    }

    /// Look inside. The session waits while the guard is held.
    pub fn lock(&self) -> MutexGuard<'_, Dock> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Transport for Model {
    fn control_in(&mut self, setup: Setup, data: &mut [u8], _timeout: Duration) -> Result<usize> {
        self.lock().control_in(setup, data)
    }

    fn control_out(&mut self, setup: Setup, data: &[u8], _timeout: Duration) -> Result<usize> {
        self.lock().control_out(setup, data)
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8], _timeout: Duration) -> Result<usize> {
        self.lock().bulk_out(endpoint, data)
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8], _timeout: Duration) -> Result<usize> {
        self.lock().bulk_in(endpoint, data)
    }

    fn submit_in(&mut self, endpoint: u8, len: usize, _timeout: Duration) -> Result<Ticket> {
        Ok(Ticket(self.lock().submit(endpoint, len)))
    }

    fn finish_in(&mut self, ticket: Ticket, data: &mut [u8], _timeout: Duration) -> Result<usize> {
        let mut dock = self.lock();
        let (endpoint, len) = dock.take_pending(ticket.0).ok_or(Error::InvalidArgument)?;
        let mut whole = vec![0; len];
        let n = dock.bulk_in(endpoint, &mut whole)?;
        if n == data.len() {
            data.copy_from_slice(&whole[..n]);
        }
        Ok(n)
    }

    fn cancel_in(&mut self, ticket: Ticket) {
        self.lock().cancel(ticket.0);
    }

    fn set_interface(&mut self) -> Result<()> {
        self.lock().set_interface();
        Ok(())
    }
}
