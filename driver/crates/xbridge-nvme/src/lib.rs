// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! NVMe driver for a drive in an ASM2464PD dock.
//!
//! The drive cannot reach the memory of the host, so its queues and all data are in the buffer of the dock. There are no
//! interrupts; the driver polls.
//!
//! ```
//! use xbridge::{Bridge, Device, Driver};
//! use xbridge_model::Model;
//! use xbridge_nvme::Nvme;
//!
//! let model = Model::nvme_disk(vec![7; 1 << 20]);
//! let mut device = Device::find(Bridge::with_transport(model, false))?;
//! let mut nvme = Nvme::attach(&mut device)?;
//! println!("{}", nvme.identity().model);
//! let mut disk = nvme.disk(1)?;
//! let mut data = vec![0; 8 * disk.block_size()];
//! disk.read(0, &mut data)?;
//! nvme.stop()?;
//! # Ok::<(), xbridge_nvme::Error>(())
//! ```
//!
//! [`Disk::write`] refuses until [`Disk::allow_writes`] was called.
#![forbid(unsafe_code)]

mod command;
mod disk;
mod error;
mod identify;
mod queue;

pub use disk::Disk;
pub use error::Error;
pub use identify::{Identity, Namespace};

use command::Command;
use queue::{Place, Queue};
use std::time::{Duration, Instant};
use xbridge::{CQ_BASE, CQ_XDATA, Device, DeviceId, Driver, HALF, SLOT, SRAM_BASE, SRAM_XDATA, SYS_BASE, SYS_XDATA};

type Result<T> = std::result::Result<T, Error>;

const CAP: u64 = 0x00;
const CC: u64 = 0x14;
const CSTS: u64 = 0x1c;
const AQA: u64 = 0x24;
const ASQ: u64 = 0x28;
const ACQ: u64 = 0x30;

/// 64-byte commands, 16-byte completions, 4 KiB pages, enabled.
const ENABLE: u32 = 4 << 20 | 6 << 16 | 1;
/// Normal shutdown.
const SHUTDOWN: u32 = 1 << 14;
const PAGE: usize = 4096;
/// Entries of the I/O submission queue.
const COMMAND_ENTRIES: u32 = 8;

// The buffer of the dock. The first half is for data, because a bulk read ends only there. Its first page is the one that
// the host can also read with control requests.
const ANSWER: usize = 0;
const ADMIN: usize = HALF;
const COMMANDS: usize = HALF + SLOT;
const PAGES: usize = HALF + 2 * SLOT;

/// An NVMe controller that is up and has told who it is.
#[derive(Debug)]
pub struct Nvme<'d> {
    device: &'d mut Device,
    identity: Identity,
    /// Most entries of an I/O queue.
    entries: u32,
    /// Distance between two doorbells.
    stride: u64,
    /// For the controller to change its state.
    limit: Duration,
    admin: Queue,
    transfers: Option<Queue>,
    /// How many of the three commands that make the I/O queues are done. None of them may run twice.
    created: usize,
    running: bool,
}

impl<'d> Driver<'d> for Nvme<'d> {
    type Error = Error;

    fn matches(id: DeviceId) -> bool {
        id.class == 0x01_0802
    }

    /// Reset the controller, give it the admin queue and ask for its identify data. Nothing is read from or written to
    /// the disk.
    fn start(device: &'d mut Device) -> Result<Self> {
        device.setup()?;
        let (low, high) = (device.read32(0, CAP)?, device.read32(0, CAP + 4)?);
        if high >> 16 & 15 != 0 {
            return Err(Error::Unsupported("the controller does not take 4 KiB pages"));
        }
        let mut nvme = Self {
            device,
            identity: Identity::default(),
            entries: (low & 0xffff) + 1,
            stride: 4 << (high & 15),
            limit: Duration::from_millis(u64::from(low >> 24) * 500 + 1000),
            admin: Queue::new(0, 2, Place { commands: ADMIN, completions: SYS_XDATA }),
            transfers: None,
            created: 0,
            running: true,
        };
        // From here on, drop turns the controller off if something fails.
        nvme.enable(0)?;
        nvme.admin.clear(nvme.device)?;
        nvme.device.write32(0, AQA, 1 << 16 | 1)?;
        for (register, address) in [(ASQ, SRAM_BASE + ADMIN as u64), (ACQ, SYS_BASE)] {
            nvme.device.write32(0, register, address as u32)?;
            nvme.device.write32(0, register + 4, (address >> 32) as u32)?;
        }
        nvme.device.bus_master(true)?;
        nvme.enable(ENABLE)?;
        nvme.identity = Identity::parse(&nvme.identify(Command::identify_controller())?);
        Ok(nvme)
    }

    fn stop(mut self) -> Result<()> {
        self.shut_down()
    }
}

impl Drop for Nvme<'_> {
    fn drop(&mut self) {
        let _ = self.shut_down();
    }
}

impl<'d> Nvme<'d> {
    /// What the controller says about itself.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Set CC and wait until CSTS follows.
    fn enable(&mut self, value: u32) -> Result<()> {
        self.device.write32(0, CC, value)?;
        self.state("the controller does not change its state", |state| {
            if state & 2 != 0 && value & 1 != 0 {
                return Err(Error::Fatal);
            }
            Ok(state & 1 == value & 1)
        })
    }

    fn state(&mut self, what: &'static str, ready: impl Fn(u32) -> Result<bool>) -> Result<()> {
        let end = Instant::now() + self.limit;
        while !ready(self.device.read32(0, CSTS)?)? {
            if Instant::now() > end {
                return Err(Error::Timeout(what));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn shut_down(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.running) {
            return Ok(());
        }
        let mut result = Ok(());
        if self.created > 0 {
            self.transfers = None;
            result = self.device.write32(0, CC, ENABLE | SHUTDOWN).map_err(Error::from);
            result = result.and_then(|()| self.state("the controller does not shut down", |s| Ok(s >> 2 & 3 == 2)));
        }
        let off = self.enable(0);
        if off.is_err() {
            // A command may still be alive in the controller and take its data from the buffer later.
            self.device.bridge().stop_transfers();
        }
        let master = self.device.bus_master(false).map_err(Error::from);
        result.and(off).and(master)
    }

    /// Run one admin command.
    fn admin(&mut self, command: Command) -> Result<()> {
        self.admin.put(&[command]);
        self.admin.publish(self.device)?;
        self.admin.ring(self.device, self.stride)?;
        self.admin.wait(self.device, self.stride)
    }

    /// Run an identify command and fetch the answer.
    fn identify(&mut self, command: Command) -> Result<[u8; PAGE]> {
        self.admin.check()?;
        let mut answer = [0; PAGE];
        self.device.bridge().sram_write(ANSWER, &answer)?;
        self.admin(command.data(SRAM_BASE + ANSWER as u64, 0))?;
        self.device.bridge().xdata_read(0, SRAM_XDATA, &mut answer)?;
        Ok(answer)
    }

    /// Open a namespace, usually 1. The first call creates the I/O queues.
    pub fn disk(&mut self, namespace: u32) -> Result<Disk<'_, 'd>> {
        if self.entries < COMMAND_ENTRIES {
            return Err(Error::Unsupported("the controller takes only shorter queues"));
        }
        let namespace = Namespace::parse(namespace, &self.identify(Command::identify_namespace(namespace))?)?;
        if self.transfers.is_none() {
            let queue = Queue::new(1, COMMAND_ENTRIES, Place { commands: COMMANDS, completions: CQ_XDATA });
            queue.clear(self.device)?;
            // Every page of the first half, where the data is. A command points to the part it needs.
            let mut pages = Vec::with_capacity(SLOT);
            for page in 0..HALF / PAGE {
                pages.extend((disk::DATA_BASE + (page * PAGE) as u64).to_le_bytes());
            }
            self.device.bridge().sram_write(PAGES, &pages)?;
            let steps = [
                Command::one_queue_pair(),
                Command::create_completion_queue(CQ_BASE, queue::COMPLETIONS),
                Command::create_submission_queue(SRAM_BASE + COMMANDS as u64, queue.entries()),
            ];
            while let Some(step) = steps.get(self.created) {
                self.admin(*step)?;
                self.created += 1;
            }
            self.transfers = Some(queue);
        }
        Ok(Disk::new(self, namespace))
    }
}
