// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::nvme::Controller;
use crate::{DRAM, LISTS, Options};
use std::any::Any;
use std::collections::BTreeMap;
use xbridge::{
    CQ_BASE, CQ_XDATA, Error, HALF, LINK_UP, LTSSM, Result, SRAM_BASE, SRAM_XDATA, SYS_BASE, SYS_XDATA, Setup, Trigger,
};

const PAGE: usize = 4096;
/// Registers of the eDMA.
const EDMA: usize = 2;
/// Register of the bulk endpoint to the host.
const ENDPOINT_IN: u16 = 0x9094;
/// Not 0 while a transfer between USB and the buffer is active.
const ACTIVE: usize = 0xc450;

/// Why a request of the host, or a packet of the device, came to nothing.
pub(crate) enum Refusal {
    /// The model found a mistake.
    Mistake(String),
    /// The request ends with this error on a real dock too.
    Failure(Error),
}

pub(crate) type Answer<T> = std::result::Result<T, Refusal>;

pub(crate) fn require(condition: bool, message: &str) -> Answer<()> {
    if condition { Ok(()) } else { Err(Refusal::Mistake(message.into())) }
}

/// What the config space of your own device says.
#[derive(Clone, Debug)]
pub struct CardInfo {
    /// Vendor and device IDs, in config-space order.
    pub identity: u32,
    /// Class code.
    pub class: u32,
    /// Revision ID.
    pub revision: u8,
    /// Subsystem vendor and device IDs.
    pub subsystem: u32,
    /// Sizes of the six BARs.
    pub bar_sizes: [usize; 6],
    /// Flags of the six BARs.
    pub bar_flags: [u32; 6],
    /// Config-space capability offset and ID, in linked-list order.
    pub capabilities: Vec<(u8, u8)>,
}

/// A device of your own for the modeled dock. An error text goes to [`Dock::errors`], and the request of the host fails.
pub trait Card: std::fmt::Debug + Send + Any {
    /// Read a BAR after address decoding.
    fn read(&mut self, dock: &mut Dock, bar: usize, offset: usize, size: usize)
    -> std::result::Result<Vec<u8>, String>;
    /// Write a BAR after address decoding.
    fn write(&mut self, dock: &mut Dock, bar: usize, offset: usize, data: &[u8]) -> std::result::Result<(), String>;
    /// Validate a BAR read before advancing the card.
    fn check_read(&mut self, _bar: usize, _offset: usize, _size: usize) -> std::result::Result<(), String> {
        Ok(())
    }
    /// Count a bulk request.
    fn bulk(&mut self) {}
    /// Advance pending operations before a read or a bulk wait.
    fn progress(&mut self, _dock: &mut Dock) -> std::result::Result<(), String> {
        Ok(())
    }
    /// Advance during a bulk read wait.
    fn wait(&mut self, dock: &mut Dock) -> std::result::Result<(), String> {
        self.progress(dock)
    }
    /// Check a config write before it is applied.
    fn config_write(&mut self, _register: usize, _value: u32, _enables: u8) -> std::result::Result<(), String> {
        Ok(())
    }
    /// Check a bulk write before the buffer is filled.
    fn bulk_write(&mut self, _offset: usize, _size: usize) -> std::result::Result<(), String> {
        Ok(())
    }
}

fn refusal_text(refusal: Refusal) -> String {
    match refusal {
        Refusal::Mistake(message) => message,
        Refusal::Failure(error) => error.to_string(),
    }
}

/// What happened, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Control request and the size of its data stage.
    Control {
        /// The fields of the request.
        setup: Setup,
        /// Bytes asked for or sent.
        size: usize,
    },
    /// Bulk transfer.
    Bulk {
        /// 0x02 to the dock, 0x81 to the host.
        endpoint: u8,
        /// Bytes asked for or sent.
        size: usize,
    },
    /// Bulk read that waits for the device.
    Submit {
        /// 0x81
        endpoint: u8,
        /// Bytes asked for.
        size: usize,
    },
    /// The host gave a bulk read up.
    Cancel,
    /// Doorbell of the eDMA.
    DmaStart {
        /// The device reads the buffer.
        read: bool,
        /// Channel.
        channel: u8,
    },
    /// A channel is through.
    DmaDone {
        /// The device read the buffer.
        read: bool,
        /// Channel.
        channel: u8,
    },
    /// The host stopped a channel.
    DmaStop {
        /// The device read the buffer.
        read: bool,
        /// Channel.
        channel: u8,
    },
    /// The device ended a bulk read.
    Trigger(Trigger),
}

/// Things that go wrong on request.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    /// PCIe completion status of every packet.
    pub completion_status: u8,
    /// Status of the firmware after every packet; 255 is a timeout.
    pub firmware_status: u8,
    /// The next transfer of any kind is one byte short.
    pub short_next: bool,
    /// The next bulk transfer is one byte short.
    pub short_bulk_next: bool,
    /// The next bulk read is one byte short.
    pub short_in_next: bool,
    /// The next transfer times out.
    pub timeout_next: bool,
    /// The eDMA never comes to an end.
    pub stall_dma: bool,
    /// The eDMA ends with an error.
    pub abort_dma: bool,
    /// The eDMA stops before all is copied.
    pub stopped_with_residual: bool,
    /// The registers of the eDMA read as ones.
    pub link_down: bool,
    /// The next doorbell of the eDMA gets lost.
    pub fail_doorbell: bool,
    /// Config requests to the device that are answered with "retry".
    pub starting: u32,
    /// Nothing answers on this bus.
    pub missing_bus: Option<u8>,
    /// NVMe status of every command.
    pub nvme_status: u16,
    /// The NVMe controller refuses the admin command with this opcode.
    pub nvme_refuse: Option<u8>,
    /// The state of the NVMe controller stays as it is.
    pub nvme_stuck: bool,
    /// The NVMe controller never completes a command.
    pub nvme_silent: bool,
}

/// A piece of memory that an address can point to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Sram,
    Sys,
    Cq,
    Dram,
    Bar(usize),
}

#[derive(Clone, Copy, Debug)]
struct Stream {
    write: bool,
    address: u64,
    size: usize,
}

/// A bulk transfer that waits for USB.
#[derive(Clone, Copy, Debug)]
struct Armed {
    to_host: bool,
    offset: usize,
    size: usize,
    trigger: bool,
    written: usize,
}

#[derive(Clone, Copy, Debug)]
struct Job {
    read: bool,
    channel: u8,
    registers: usize,
}

/// The inside of a [`Model`](crate::Model). Tests may change everything here.
#[derive(Debug)]
pub struct Dock {
    options: Options,
    /// The 512 KiB buffer.
    pub sram: Vec<u8>,
    /// The page for status words.
    pub sys: Vec<u8>,
    /// The completion page.
    pub cq: Vec<u8>,
    /// Memory of the dock's processor, two banks.
    pub xdata: [Vec<u8>; 2],
    /// Config space of the function on each bus.
    pub config: Vec<Vec<u8>>,
    /// Memory of the device.
    pub dram: Vec<u8>,
    /// Content of the BARs.
    pub bars: [Vec<u8>; 6],
    bar_flags: [u32; 6],
    bar_sizes: [usize; 6],
    external: Option<Box<dyn Card>>,
    /// Your device refused to go on, so the transfer that waits for it fails.
    failed_wait: bool,
    probing: [bool; 6],
    stream: Option<Stream>,
    /// A packet for the host that nobody fetched.
    leftover: Vec<u8>,
    /// Packets of the bulk endpoint to the host, as the dock and the host count them.
    counts: [usize; 2],
    armed: Option<Armed>,
    completion: [u8; 8],
    jobs: Vec<Job>,
    in_progress: bool,
    pending: BTreeMap<u64, (u8, usize)>,
    next_ticket: u64,
    controller: Option<Controller>,
    /// Every request and what followed.
    pub log: Vec<Event>,
    /// Mistakes of the host or of the device's program.
    pub errors: Vec<String>,
    /// Config writes as bus and register.
    pub config_writes: Vec<(u8, u16)>,
    /// What goes wrong.
    pub faults: Faults,
}

pub(crate) fn get16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}

pub(crate) fn get32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

pub(crate) fn get64(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

pub(crate) fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Offset of an address in a piece of memory, if all of it is inside.
fn inside(address: u64, size: usize, base: u64, length: usize) -> Option<usize> {
    let offset = address.checked_sub(base)?;
    let room = (length as u64).checked_sub(offset)?;
    (size as u64 <= room).then_some(offset as usize)
}

struct Endpoint {
    identity: u32,
    class: u32,
    sizes: [usize; 6],
    flags: [u32; 6],
}

impl Dock {
    pub(crate) fn accelerator(options: Options) -> Self {
        let endpoint = Endpoint {
            identity: 0x0001_1234,
            class: 0x12_0000,
            sizes: [0x40_0000, 0, 0x2000, 0x8000, 0x40, 0],
            // BAR0 64-bit prefetchable, BAR3 32-bit prefetchable, BAR4 I/O
            flags: [12, 0, 0, 8, 1, 0],
        };
        Self::new(options, endpoint, None)
    }

    pub(crate) fn nvme(options: Options, disk: Option<Vec<u8>>) -> Self {
        let endpoint = Endpoint {
            identity: 0x0002_1234,
            class: 0x01_0802,
            sizes: [PAGE * 4, 0, 0, 0, 0, 0],
            flags: [4, 0, 0, 0, 0, 0],
        };
        let controller = Controller::new(disk);
        let capabilities = controller.capabilities();
        let mut dock = Self::new(options, endpoint, Some(controller));
        dock.bars[0][..8].copy_from_slice(&capabilities.to_le_bytes());
        dock
    }

    pub(crate) fn external(options: Options, info: CardInfo, device: Box<dyn Card>) -> Self {
        let endpoint = Endpoint { identity: info.identity, class: info.class, sizes: [0; 6], flags: info.bar_flags };
        let mut dock = Self::new(options, endpoint, None);
        dock.bar_sizes = info.bar_sizes;
        let function = &mut dock.config[usize::from(dock.options.endpoint_bus)];
        function[8] = info.revision;
        put32(function, 0x2c, info.subsystem);
        function[0x34] = info.capabilities.first().map_or(0, |cap| cap.0);
        function[0x50..0x54].fill(0);
        function[0x100..0x104].fill(0);
        for (i, &(offset, kind)) in info.capabilities.iter().enumerate() {
            function[usize::from(offset)] = kind;
            function[usize::from(offset) + 1] = info.capabilities.get(i + 1).map_or(0, |cap| cap.0);
        }
        // The device control register of the PCIe capability as after a reset.
        for &(offset, _) in info.capabilities.iter().filter(|&&(offset, kind)| kind == 0x10 && offset < 0xf0) {
            function[usize::from(offset) + 8..][..2].copy_from_slice(&0x2810u16.to_le_bytes());
        }
        dock.external = Some(device);
        dock
    }

    /// Access the concrete external device while holding the model lock.
    pub fn card<T: Card>(&mut self) -> Option<&mut T> {
        (self.external.as_deref_mut()? as &mut dyn Any).downcast_mut()
    }

    /// Read dock memory as a bus master.
    pub fn card_read(&mut self, address: u64, size: usize) -> std::result::Result<Vec<u8>, String> {
        self.require_master().map_err(refusal_text)?;
        let valid = [(SRAM_BASE, self.sram.len()), (SYS_BASE, self.sys.len()), (CQ_BASE, self.cq.len())]
            .into_iter()
            .any(|(base, len)| inside(address, size, base, len).is_some());
        if !valid {
            return Err(format!("unmapped memory {address:#x}+{size:#x}"));
        }
        self.read_memory(address, size).map_err(refusal_text)
    }

    /// Write dock memory as a bus master.
    pub fn card_write(&mut self, address: u64, data: &[u8]) -> std::result::Result<(), String> {
        self.require_master().map_err(refusal_text)?;
        let valid = [(SRAM_BASE, self.sram.len()), (SYS_BASE, self.sys.len()), (CQ_BASE, self.cq.len())]
            .into_iter()
            .any(|(base, len)| inside(address, data.len(), base, len).is_some());
        if !valid {
            return Err(format!("unmapped memory {address:#x}+{:#x}", data.len()));
        }
        self.write_memory(address, data, true).map_err(refusal_text)
    }

    /// Check whether PCIe bus mastering is enabled.
    pub fn card_require_master(&self) -> std::result::Result<(), String> {
        self.require_master().map_err(refusal_text)
    }

    /// Read an endpoint configuration word.
    pub fn card_config16(&self, offset: usize) -> u16 {
        let config = &self.config[usize::from(self.options.endpoint_bus)];
        u16::from_le_bytes([config[offset], config[offset + 1]])
    }

    /// Direction, offset and size of the armed transfer.
    pub fn armed(&self) -> Option<(bool, usize, usize)> {
        self.armed.map(|a| (a.to_host, a.offset, a.size))
    }

    fn new(options: Options, endpoint: Endpoint, controller: Option<Controller>) -> Self {
        let last = usize::from(options.endpoint_bus);
        let mut config = vec![vec![0; PAGE]; last + 1];
        for bridge in &mut config[..last] {
            put32(bridge, 0, 0x2464_1b21);
            bridge[4] = 6;
            bridge[0x0e] = 1;
        }
        let function = &mut config[last];
        put32(function, 0, endpoint.identity);
        put32(function, 8, endpoint.class << 8 | 1);
        function[6] = 16;
        function[0x34] = 0x50;
        put32(function, 0x50, 5); // MSI capability
        put32(function, 0x100, 0x0001_000b); // vendor-specific extended capability
        for (bar, flags) in endpoint.flags.into_iter().enumerate() {
            put32(function, 0x10 + 4 * bar, flags);
        }
        let mut xdata = [vec![0; 0x1_0000], vec![0; 0x1_0000]];
        xdata[0][usize::from(LTSSM)] = LINK_UP;
        Self {
            sram: vec![0; xbridge::SRAM_SIZE],
            sys: vec![0; PAGE],
            cq: vec![0; PAGE],
            xdata,
            config,
            dram: vec![0; options.dram_size],
            bars: endpoint.sizes.map(|size| vec![0; size]),
            bar_flags: endpoint.flags,
            bar_sizes: endpoint.sizes,
            external: None,
            failed_wait: false,
            options,
            probing: [false; 6],
            stream: None,
            leftover: Vec::new(),
            counts: [0; 2],
            armed: None,
            completion: [0; 8],
            jobs: Vec::new(),
            in_progress: false,
            pending: BTreeMap::new(),
            next_ticket: 1,
            controller,
            log: Vec::new(),
            errors: Vec::new(),
            config_writes: Vec::new(),
            faults: Faults::default(),
        }
    }

    /// What ends a bulk read.
    pub fn set_trigger(&mut self, trigger: Trigger) {
        self.options.trigger = trigger;
    }

    /// PCIe bus of the device.
    pub fn endpoint_bus(&self) -> u8 {
        self.options.endpoint_bus
    }

    /// True if a stream waits for its data.
    pub fn is_streaming(&self) -> bool {
        self.stream.is_some()
    }

    /// True if a bulk transfer to or from the buffer waits for USB.
    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// Bulk reads that wait for the device.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Content of the modeled NVMe disk.
    pub fn disk(&mut self) -> Option<&mut Vec<u8>> {
        self.controller.as_mut()?.disk.as_mut()
    }

    fn function(&self) -> &[u8] {
        &self.config[usize::from(self.options.endpoint_bus)]
    }

    pub(crate) fn require_master(&self) -> Answer<()> {
        require(self.function()[4] & 4 != 0, "bus mastering is off")
    }

    /// One config request. A write returns the new content.
    fn config_request(&mut self, address: u64, write: Option<u32>, enables: u8) -> Answer<u32> {
        let (bus, register) = (address >> 24, (address & 4095) as usize);
        let last = self.options.endpoint_bus;
        if self.faults.missing_bus.map(u64::from) == Some(bus) {
            return Err(Refusal::Mistake("unsupported request".into()));
        }
        if write.is_some() {
            self.config_writes.push((bus as u8, register as u16));
        }
        let known = bus <= u64::from(last) && address >> 16 & 0xff == 0 && register.is_multiple_of(4);
        require(known, "unknown PCI function")?;
        let bus = bus as usize;
        for (parent, bridge) in self.config[..bus].iter().enumerate() {
            let routed = usize::from(bridge[0x19]) == parent + 1 && usize::from(bridge[0x1a]) >= bus;
            require(routed, "unrouted bus")?;
        }
        if bus == usize::from(last)
            && let Some(word) = write
            && let Some(device) = self.external.as_mut()
        {
            device.config_write(register, word, enables).map_err(Refusal::Mistake)?;
        }
        let data = &mut self.config[bus];
        if bus == usize::from(last) && (0x10..0x28).contains(&register) {
            let bar = (register - 0x10) / 4;
            if write == Some(u32::MAX) && enables == 15 {
                require(data[4] & 7 == 0, "BAR probe with decoding enabled")?;
                self.probing[bar] = true;
                return Ok(0);
            }
            if write.is_none() && self.probing[bar] {
                let mask = |bar: usize| (self.bar_sizes[bar] as u64).wrapping_neg();
                if bar > 0 && self.bar_flags[bar - 1] & 6 == 4 {
                    return Ok((mask(bar - 1) >> 32) as u32);
                }
                let flags = self.bar_flags[bar];
                let writable = if flags & 1 != 0 { 0xfffc } else { 0xffff_fff0 };
                return Ok(if self.bar_sizes[bar] == 0 { 0 } else { mask(bar) as u32 & writable | flags });
            }
            self.probing[bar] = false;
        }
        if let Some(word) = write {
            for (i, byte) in word.to_le_bytes().into_iter().enumerate() {
                if enables & 1 << i != 0 {
                    data[register + i] = byte;
                }
            }
        }
        Ok(get32(data, register))
    }

    fn area(&self, area: Area) -> &[u8] {
        match area {
            Area::Sram => &self.sram,
            Area::Sys => &self.sys,
            Area::Cq => &self.cq,
            Area::Dram => &self.dram,
            Area::Bar(bar) => &self.bars[bar],
        }
    }

    fn area_mut(&mut self, area: Area) -> &mut [u8] {
        match area {
            Area::Sram => &mut self.sram,
            Area::Sys => &mut self.sys,
            Area::Cq => &mut self.cq,
            Area::Dram => &mut self.dram,
            Area::Bar(bar) => &mut self.bars[bar],
        }
    }

    fn mapping(&self, address: u64, size: usize) -> Answer<(Area, usize)> {
        let fixed = [
            (SRAM_BASE, Area::Sram),
            (SYS_BASE, Area::Sys),
            (CQ_BASE, Area::Cq),
            (DRAM, Area::Dram),
            (LISTS, Area::Bar(0)),
        ];
        for (base, area) in fixed {
            if self.external.is_some() && matches!(area, Area::Dram | Area::Bar(_)) {
                continue;
            }
            if let Some(offset) = inside(address, size, base, self.area(area).len()) {
                return Ok((area, offset));
            }
        }
        let function = self.function();
        if function[4] & 2 != 0 {
            for (bar, &aperture) in self.bar_sizes.iter().enumerate() {
                let flags = self.bar_flags[bar];
                if aperture == 0 || flags & 1 != 0 {
                    continue;
                }
                let mut base = u64::from(get32(function, 0x10 + 4 * bar) & !15);
                if flags & 6 == 4 {
                    base |= u64::from(get32(function, 0x14 + 4 * bar)) << 32;
                }
                if let Some(offset) = inside(address, size, base, self.bar_sizes[bar]) {
                    return Ok((Area::Bar(bar), offset));
                }
            }
        }
        Err(Refusal::Mistake(format!("unmapped memory {address:#x}+{size:#x}")))
    }

    /// Read what an address points to.
    pub(crate) fn read_memory(&mut self, address: u64, size: usize) -> Answer<Vec<u8>> {
        let (area, offset) = self.mapping(address, size)?;
        if let Area::Bar(bar) = area
            && let Some(mut device) = self.external.take()
        {
            let result = device.check_read(bar, offset, size).and_then(|()| device.progress(self)).and_then(|()| {
                if self.faults.link_down { Ok(vec![0xff; size]) } else { device.read(self, bar, offset, size) }
            });
            self.external = Some(device);
            return result.map_err(Refusal::Mistake);
        }
        if area == Area::Bar(EDMA) {
            self.progress();
            if self.faults.link_down {
                return Ok(vec![0xff; size]);
            }
        }
        Ok(self.area(area)[offset..offset + size].to_vec())
    }

    /// Write to where an address points. `device`: as bus master.
    pub(crate) fn write_memory(&mut self, address: u64, value: &[u8], device: bool) -> Answer<()> {
        let (area, offset) = self.mapping(address, value.len())?;
        if let Area::Bar(bar) = area
            && let Some(mut external) = self.external.take()
        {
            let result = external.write(self, bar, offset, value);
            self.external = Some(external);
            return result.map_err(Refusal::Mistake);
        }
        if device && let Some(armed) = self.armed.as_mut().filter(|armed| armed.to_host) {
            match area {
                Area::Sram => {
                    let half = armed.offset <= offset && offset + value.len() <= armed.offset + armed.size;
                    require(half, "DMA outside armed SRAM half")?;
                    armed.written += value.len();
                }
                Area::Cq => {
                    let valid = match self.options.trigger {
                        Trigger::Dword => offset == 12 && value == [0; 4],
                        Trigger::NvmePhase => offset == 0 && value.len() == 16 && value[14] & 1 != 0,
                    };
                    require(valid, "trigger does not match selected rule")?;
                    require(armed.written > 0, "trigger before payload")?;
                    // A real dock did not end a read at the second half.
                    armed.trigger = armed.offset < HALF;
                    self.log.push(Event::Trigger(self.options.trigger));
                }
                Area::Sys => require(false, "bridge signal write collides with armed IN")?,
                _ => {}
            }
        }
        self.area_mut(area)[offset..offset + value.len()].copy_from_slice(value);
        self.device_register(area, offset, value)
    }

    /// Let the device act on a write to one of its registers.
    fn device_register(&mut self, area: Area, offset: usize, value: &[u8]) -> Answer<()> {
        if let Some(mut controller) = self.controller.take() {
            let result = if area == Area::Bar(0) { controller.register(self, offset, value) } else { Ok(()) };
            self.controller = Some(controller);
            return result;
        }
        if area != Area::Bar(EDMA) || !matches!(offset, 0x10 | 0x30) || value.len() != 4 {
            return Ok(());
        }
        let bell = get32(value, 0);
        let (read, channel) = (offset == 0x30, (bell & 7) as u8);
        require(channel < 4, "invalid DMA channel")?;
        let registers = if read { 0x300 } else { 0x200 } + usize::from(channel) * 0x200;
        let running = self.jobs.iter().position(|job| (job.read, job.channel) == (read, channel));
        let edma = &mut self.bars[EDMA];
        if bell & 0x8000_0000 != 0 {
            running.map(|job| self.jobs.remove(job));
            put32(edma, registers, 3 << 5);
            self.log.push(Event::DmaStop { read, channel });
            return Ok(());
        }
        require(edma[if read { 0x2c } else { 0x0c }] & 1 != 0, "DMA engine disabled")?;
        require(running.is_none(), "busy DMA channel")?;
        let control = get32(edma, registers);
        require(control & 0x18 == 0, "unexpected DMA interrupts")?;
        self.jobs.push(Job { read, channel, registers });
        put32(edma, registers, control & !0x60 | 0x20);
        self.log.push(Event::DmaStart { read, channel });
        Ok(())
    }

    /// End the jobs of the eDMA. That happens when the host polls or waits, so it can fill the other half of the buffer
    /// before.
    fn progress(&mut self) {
        if self.faults.stall_dma || self.in_progress {
            return;
        }
        self.in_progress = true;
        for job in self.jobs.clone() {
            let control = get32(&self.bars[EDMA], job.registers) & !0x60;
            if self.faults.stopped_with_residual {
                put32(&mut self.bars[EDMA], job.registers, control | 0x60);
                continue;
            }
            let state = match self.copy(job) {
                Ok(()) => {
                    put32(&mut self.bars[EDMA], job.registers + 8, 0);
                    self.log.push(Event::DmaDone { read: job.read, channel: job.channel });
                    0x60
                }
                Err(Refusal::Mistake(message)) => {
                    self.errors.push(message);
                    0x40
                }
                Err(Refusal::Failure(_)) => 0x40,
            };
            put32(&mut self.bars[EDMA], job.registers, control | state);
            self.jobs.retain(|other| (other.read, other.channel) != (job.read, job.channel));
        }
        self.in_progress = false;
    }

    fn copy(&mut self, job: Job) -> Answer<()> {
        let registers: [u8; 36] = self.bars[EDMA][job.registers..][..36].try_into().unwrap();
        require(!self.faults.abort_dma, "injected eDMA abort")?;
        self.require_master()?;
        let control = get32(&registers, 0);
        if control & 0x200 == 0 {
            let size = get32(&registers, 8) as usize;
            require(size > 0, "zero DMA length")?;
            let data = self.read_memory(get64(&registers, 12), size)?;
            return self.write_memory(get64(&registers, 20), &data, true);
        }
        require(control & 0x100 != 0, "initial consumer cycle")?;
        let mut pointer = get64(&registers, 28);
        for _ in 0..32 {
            let entry = self.read_memory(pointer, 24)?;
            let (flags, size) = (get32(&entry, 0), get32(&entry, 4) as usize);
            if flags & 1 == 0 {
                return Ok(());
            }
            require(flags & 0x1e == 0 && size != 0, "invalid linked-list descriptor")?;
            let data = self.read_memory(get64(&entry, 8), size)?;
            self.write_memory(get64(&entry, 16), &data, true)?;
            pointer += 24;
        }
        require(false, "unterminated linked list")
    }

    /// Where the dock's processor sees an address: its own memory or one of three windows.
    fn processor_memory(&mut self, bank: usize, address: usize) -> &mut u8 {
        let windows = [
            (usize::from(SYS_XDATA), &mut self.sys),
            (usize::from(CQ_XDATA), &mut self.cq),
            (usize::from(SRAM_XDATA), &mut self.sram),
        ];
        if bank == 0 {
            for (base, memory) in windows {
                if (base..base + PAGE).contains(&address) {
                    return &mut memory[address - base];
                }
            }
        }
        &mut self.xdata[bank][address]
    }

    fn packet(&mut self, kind: u8, enables: u8, address: u64, word: u32) -> Answer<()> {
        let write = kind & 0x40 != 0;
        let mut status = self.faults.completion_status;
        let mut result = 0;
        match kind {
            4 | 5 | 0x44 | 0x45
                if address >> 24 == u64::from(self.options.endpoint_bus) && self.faults.starting > 0 =>
            {
                self.faults.starting -= 1;
                status = 2;
            }
            4 | 5 | 0x44 | 0x45 => result = self.config_request(address, write.then_some(word), enables)?,
            0x20 => result = get32(&self.read_memory(address, 4)?, 0),
            0x60 => {
                if self.faults.fail_doorbell && matches!(self.mapping(address, 4)?, (Area::Bar(EDMA), 0x10 | 0x30)) {
                    self.faults.fail_doorbell = false;
                    return Err(Refusal::Failure(Error::Io));
                }
                let mut value = word.to_le_bytes();
                if enables != 15 {
                    let old = self.read_memory(address, 4)?;
                    for (i, byte) in value.iter_mut().enumerate() {
                        if enables & 1 << i == 0 {
                            *byte = old[i];
                        }
                    }
                }
                self.write_memory(address, &value, false)?;
            }
            _ => return Err(Refusal::Mistake("unknown TLP type".into())),
        }
        self.completion[..4].copy_from_slice(&result.to_le_bytes());
        self.completion[4..].copy_from_slice(&[status << 5, 0, 0, self.faults.firmware_status]);
        Ok(())
    }

    fn read_request(&mut self, setup: Setup, data: &mut [u8]) -> Answer<usize> {
        match (setup.kind, setup.request) {
            // E4 reads the memory of the dock's processor.
            (0xc0, 0xe4) => {
                let bank = usize::from(setup.index >> 8);
                require(bank < 2, "invalid XDATA bank")?;
                let n = data.len().min(if self.options.usb2 { 64 } else { 512 });
                let first = usize::from(setup.value);
                require(first + n <= 0x1_0000, "XDATA read overflow")?;
                for (address, byte) in (first..).zip(&mut data[..n]) {
                    *byte = *self.processor_memory(bank, address);
                    if (bank, address) == (0, ACTIVE) && self.armed.is_some() {
                        *byte = 1;
                    }
                }
                Ok(n)
            }
            // F0 returns the completion of the last packet.
            (0xc0, 0xf0) => {
                require(data.len() == 8, "wrong completion length")?;
                data.copy_from_slice(&self.completion);
                Ok(8)
            }
            (_, 0xf0) => Err(Refusal::Mistake("wrong TLP payload".into())),
            _ => Err(Refusal::Mistake("unknown USB request".into())),
        }
    }

    fn write_request(&mut self, setup: Setup, data: &[u8]) -> Answer<usize> {
        let Setup { kind, request, value, index } = setup;
        match (kind, request) {
            // E5 writes one byte of the memory of the dock's processor.
            (0x40, 0xe5) => {
                let bank = usize::from(index >> 8);
                require(data.is_empty() && bank < 2, "invalid E5 data stage")?;
                *self.processor_memory(bank, value.into()) = index as u8;
                if (bank, value) == (0, ENDPOINT_IN) && index & 1 != 0 {
                    self.counts[0] = 0;
                }
            }
            // F0 sends a packet or arms a stream.
            (_, 0xf0) => {
                require(kind == 0x40 && data.len() == 12, "wrong TLP payload")?;
                let (address, word) = (get64(data, 0), get32(data, 8));
                let [enables, kind] = value.to_be_bytes();
                let aligned = address.is_multiple_of(4) && enables & 15 != 0 && enables & !15 == 0;
                require(aligned, "invalid TLP alignment/BE")?;
                match index & 3 {
                    0 => self.packet(kind, enables, address, word)?,
                    mode => {
                        let write = mode == 1;
                        let valid = mode != 3 && kind == if write { 0x60 } else { 0x20 };
                        require(valid, "invalid stream")?;
                        self.stream = if word == 0 {
                            None
                        } else {
                            let size = usize::try_from(u64::from(word) * 4);
                            let size = size.map_err(|_| Refusal::Mistake("invalid stream".into()))?;
                            Some(Stream { write, address, size })
                        };
                    }
                }
            }
            // F2 arms a bulk transfer to or from the buffer.
            (0x40, 0xf2) => {
                let size = usize::from(value & 0x7fff) * 512;
                let [slots, start] = index.to_be_bytes().map(usize::from);
                let slots = slots.max(1);
                let fits = data.is_empty() && size != 0 && start + slots <= 32 && size <= slots * xbridge::SLOT;
                require(fits, "invalid F2 range")?;
                require(self.armed.is_none(), "F2 rearmed before completion")?;
                let (to_host, offset) = (value & 0x8000 != 0, start * xbridge::SLOT);
                self.armed = Some(Armed { to_host, offset, size, trigger: false, written: 0 });
            }
            (0x40, 0xf3) => {
                require(data.is_empty(), "F3 data stage")?;
                self.xdata[0][usize::from(LTSSM)] = if value & 1 != 0 { LINK_UP } else { 0 };
            }
            _ => return Err(Refusal::Mistake("unknown USB request".into())),
        }
        Ok(data.len())
    }

    /// Note a mistake; the host sees a protocol error.
    fn outcome<T>(&mut self, answer: Answer<T>) -> Result<T> {
        answer.map_err(|refusal| match refusal {
            Refusal::Failure(error) => error,
            Refusal::Mistake(message) => {
                self.errors.push(message);
                Error::Protocol
            }
        })
    }

    fn control(&mut self, setup: Setup, size: usize, run: impl FnOnce(&mut Self) -> Answer<usize>) -> Result<usize> {
        self.log.push(Event::Control { setup, size });
        if std::mem::take(&mut self.faults.timeout_next) {
            return Err(Error::Timeout);
        }
        let answer = run(self);
        let n = self.outcome(answer)?;
        if n > 0 && std::mem::take(&mut self.faults.short_next) {
            return Ok(n - 1);
        }
        Ok(n)
    }

    /// A control request to the host.
    pub fn control_in(&mut self, setup: Setup, data: &mut [u8]) -> Result<usize> {
        self.control(setup, data.len(), |dock| dock.read_request(setup, data))
    }

    /// A control request to the dock.
    pub fn control_out(&mut self, setup: Setup, data: &[u8]) -> Result<usize> {
        self.control(setup, data.len(), |dock| dock.write_request(setup, data))
    }

    fn bulk(&mut self, endpoint: u8, size: usize, run: impl FnOnce(&mut Self) -> Answer<()>) -> Result<usize> {
        if std::mem::take(&mut self.faults.timeout_next) {
            return Err(Error::Timeout);
        }
        self.log.push(Event::Bulk { endpoint, size });
        if let Some(card) = self.external.as_mut() {
            card.bulk();
        }
        let answer = run(self);
        self.outcome(answer)?;
        let faults = &mut self.faults;
        let to_host = endpoint == 0x81;
        if faults.short_next || faults.short_bulk_next || faults.short_in_next && to_host {
            faults.short_next = false;
            faults.short_bulk_next = false;
            faults.short_in_next &= !to_host;
            return Ok(size.saturating_sub(1));
        }
        Ok(size)
    }

    /// A bulk transfer to the dock.
    pub fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize> {
        self.bulk(endpoint, data.len(), |dock| {
            if endpoint == 2
                && let Some(stream) = dock.stream.filter(|stream| stream.write)
            {
                require(data.len() == stream.size, "stream length mismatch")?;
                dock.write_memory(stream.address, data, false)?;
                dock.stream = None;
            } else if endpoint == 2
                && let Some(armed) = dock.armed.filter(|armed| !armed.to_host)
            {
                require(data.len() == armed.size, "F2 length mismatch")?;
                // The device must be through with this part of the buffer.
                let (start, end) = (armed.offset as i128, (armed.offset + armed.size) as i128);
                for job in dock.jobs.iter().filter(|job| job.read) {
                    let registers = &dock.bars[EDMA][job.registers..];
                    let source = i128::from(get64(registers, 12)) - i128::from(SRAM_BASE);
                    let free = end <= source || source + i128::from(get32(registers, 8)) <= start;
                    require(free, "SRAM half reused during DMA")?;
                }
                if let Some(device) = dock.external.as_mut() {
                    device.bulk_write(armed.offset, data.len()).map_err(Refusal::Mistake)?;
                }
                dock.sram[armed.offset..armed.offset + armed.size].copy_from_slice(data);
                dock.armed = None;
            } else {
                require(false, "unarmed bulk endpoint")?;
            }
            Ok(())
        })
    }

    /// A bulk transfer to the host.
    pub fn bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<usize> {
        if std::mem::take(&mut self.failed_wait) {
            return Err(Error::Protocol);
        }
        self.bulk(endpoint, data.len(), |dock| {
            // The numbers in the packets start again after 32, or after 2 on USB 2. The host drops a packet with a wrong one.
            let (packet, numbers) = if dock.options.usb2 { (512, 2) } else { (1024, 32) };
            if endpoint == 0x81 && dock.counts[0] % numbers != dock.counts[1] % numbers {
                return Err(Refusal::Failure(Error::Timeout));
            }
            let packets = data.len().div_ceil(packet);
            if endpoint == 0x81
                && let Some(stream) = dock.stream.filter(|stream| !stream.write)
            {
                require(data.len() == stream.size, "stream length mismatch")?;
                let mut packets = std::mem::take(&mut dock.leftover);
                packets.extend(dock.read_memory(stream.address, stream.size)?);
                dock.leftover = packets.split_off(stream.size);
                data.copy_from_slice(&packets);
                dock.stream = None;
            } else if endpoint == 0x81
                && let Some(armed) = dock.armed.filter(|armed| armed.to_host)
            {
                require(data.len() == armed.size, "F2 length mismatch")?;
                if !armed.trigger {
                    return Err(Refusal::Failure(Error::Timeout));
                }
                data.copy_from_slice(&dock.sram[armed.offset..armed.offset + armed.size]);
                dock.armed = None;
            } else {
                require(false, "unarmed bulk endpoint")?;
            }
            dock.counts = dock.counts.map(|count| count + packets);
            Ok(())
        })
    }

    /// The program ends after the first packet of a stream to the host. The next packet stays at the endpoint.
    pub fn break_off(&mut self) {
        let packet = if self.options.usb2 { 512 } else { 1024 };
        if let Some(stream) = self.stream.take_if(|stream| !stream.write && stream.size > packet) {
            let size = packet.min(stream.size - packet);
            if let Ok(data) = self.read_memory(stream.address + packet as u64, size) {
                self.leftover = data;
                self.counts = self.counts.map(|count| count + 1);
            }
        }
    }

    /// The host selects the interface again. Both sides count from 0, and a packet that nobody fetched is gone.
    pub fn set_interface(&mut self) {
        if self.armed.is_some() || !self.pending.is_empty() {
            self.errors.push("SET_INTERFACE during a bulk transfer".into());
        }
        self.leftover.clear();
        self.stream = None;
        self.counts = [0; 2];
    }

    /// Accept a bulk read that waits for the device.
    pub fn submit(&mut self, endpoint: u8, size: usize) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        self.pending.insert(ticket, (endpoint, size));
        self.log.push(Event::Submit { endpoint, size });
        ticket
    }

    /// The device gets on with its work, then the transfer runs with [`bulk_in`](Self::bulk_in).
    pub fn take_pending(&mut self, ticket: u64) -> Option<(u8, usize)> {
        let transfer = self.pending.remove(&ticket)?;
        if transfer.0 == 0x81 {
            if let Some(mut device) = self.external.take() {
                let result = device.wait(self);
                self.external = Some(device);
                if let Err(error) = result {
                    self.errors.push(error);
                    self.failed_wait = true;
                }
            } else {
                self.progress();
            }
        }
        Some(transfer)
    }

    /// The host gives a bulk read up.
    pub fn cancel(&mut self, ticket: u64) {
        self.pending.remove(&ticket);
        self.log.push(Event::Cancel);
    }

    /// Write to memory as the device does it. `Err` holds the mistake.
    pub fn device_write(&mut self, address: u64, data: &[u8]) -> std::result::Result<(), String> {
        self.write_memory(address, data, true).map_err(|refusal| match refusal {
            Refusal::Mistake(message) => message,
            Refusal::Failure(error) => error.to_string(),
        })
    }
}
