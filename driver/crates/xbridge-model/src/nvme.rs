// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! A made-up NVMe controller.
use crate::dock::{Answer, Dock, Refusal, get16, get32, get64, put32, require};

const CC: usize = 0x14;
const CSTS: usize = 0x1c;
const AQA: usize = 0x24;
const DOORBELLS: usize = 0x1000;
const PAGE: usize = 4096;
pub(crate) const BLOCK: usize = 512;
/// Largest transfer of one command, as a power of two of pages.
const MDTS: u8 = 4;

mod status {
    pub const OK: u16 = 0;
    pub const INVALID_OPCODE: u16 = 1;
    pub const INVALID_FIELD: u16 = 2;
    pub const INVALID_NAMESPACE: u16 = 0x0b;
    pub const OUT_OF_RANGE: u16 = 0x80;
    pub const INVALID_QUEUE: u16 = 0x101;
}

#[derive(Clone, Copy, Debug, Default)]
struct Ring {
    base: u64,
    entries: u32,
    head: u32,
    tail: u32,
}

impl Ring {
    fn new(base: u64, entries: u32) -> Self {
        Self { base, entries, head: 0, tail: 0 }
    }
}

/// A submission queue and its completion queue.
#[derive(Clone, Copy, Debug, Default)]
struct Pair {
    submission: Ring,
    completion: Ring,
    /// Phase bit of the next completion.
    phase: bool,
}

/// Without a disk, the controller takes one identify command at a time.
#[derive(Debug)]
pub(crate) struct Controller {
    pub(crate) disk: Option<Vec<u8>>,
    /// Admin queues and one I/O pair.
    pairs: [Pair; 2],
}

impl Controller {
    pub(crate) fn new(disk: Option<Vec<u8>>) -> Self {
        assert!(disk.as_ref().is_none_or(|disk| disk.len().is_multiple_of(BLOCK)), "whole blocks only");
        Self { disk, pairs: Default::default() }
    }

    /// 2 or 16 entries, contiguous queues, ready within 0.5 s, NVM commands, 4 KiB pages.
    pub(crate) fn capabilities(&self) -> u64 {
        let entries = if self.disk.is_some() { 16 } else { 2 };
        (entries - 1) | 1 << 16 | 1 << 24 | 1 << 37
    }

    pub(crate) fn register(&mut self, dock: &mut Dock, offset: usize, value: &[u8]) -> Answer<()> {
        require(value.len() == 4, "registers take 4-byte writes here")?;
        let word = get32(value, 0);
        match offset {
            CC if dock.faults.nvme_stuck => {}
            CC => {
                if word & 1 != 0 {
                    require(word >> 16 & 15 == 6 && word >> 20 & 15 == 4, "queue entry sizes")?;
                    if dock.bars[0][CSTS] & 1 == 0 || self.disk.is_none() {
                        self.enable(dock);
                    }
                }
                let shutdown = if self.disk.is_some() && word >> 14 & 3 != 0 { 2 << 2 } else { 0 };
                put32(&mut dock.bars[0], CSTS, word & 1 | shutdown);
            }
            DOORBELLS => self.submitted(dock, 0, word)?,
            _ if self.disk.is_none() => {}
            0x1004 => self.taken(0, word)?,
            0x1008 => self.submitted(dock, 1, word)?,
            0x100c => self.taken(1, word)?,
            _ => {}
        }
        Ok(())
    }

    fn enable(&mut self, dock: &Dock) {
        let registers = &dock.bars[0];
        let sizes = get32(registers, AQA);
        let submission = Ring::new(get64(registers, 0x28), (sizes & 0xfff) + 1);
        let completion = Ring::new(get64(registers, 0x30), (sizes >> 16 & 0xfff) + 1);
        self.pairs = [Pair { submission, completion, phase: true }, Pair::default()];
    }

    /// The host has read completions up to `head`.
    fn taken(&mut self, pair: usize, head: u32) -> Answer<()> {
        let ring = &mut self.pairs[pair].completion;
        require(head < ring.entries, "completion doorbell outside the queue")?;
        ring.head = head;
        Ok(())
    }

    /// The host has written commands up to `tail`.
    fn submitted(&mut self, dock: &mut Dock, pair: usize, tail: u32) -> Answer<()> {
        require(dock.bars[0][CSTS] & 1 != 0, "doorbell while the controller is off")?;
        dock.require_master()?;
        if self.disk.is_none() {
            // The queues are read with the command here, not when the controller starts.
            let head = self.pairs[0].submission.head;
            self.enable(dock);
            self.pairs[0].submission.head = head;
            let next = (head + 1) % self.pairs[0].submission.entries;
            require(tail == next, "one command at a time")?;
        }
        let queues = self.pairs[pair];
        require(tail < queues.submission.entries, "submission doorbell outside the queue")?;
        let bases = queues.submission.base | queues.completion.base;
        require(bases.is_multiple_of(PAGE as u64), "queues start on a page")?;
        while self.pairs[pair].submission.head != tail {
            let ring = &mut self.pairs[pair].submission;
            let address = ring.base.checked_add(64 * u64::from(ring.head));
            let address = address.ok_or_else(|| Refusal::Mistake("submission queue overflow".into()))?;
            let entry = dock.read_memory(address, 64)?;
            if self.disk.is_none() {
                require(entry[0] == 6 && entry[40] == 1, "only identify controller")?;
            }
            ring.head = (ring.head + 1) % ring.entries;
            if dock.faults.nvme_silent {
                continue;
            }
            let status = match dock.faults.nvme_status {
                status::OK if pair == 0 && dock.faults.nvme_refuse == Some(entry[0]) => status::INVALID_FIELD,
                status::OK if pair == 0 => self.admin(dock, &entry)?,
                status::OK => self.transfer(dock, &entry)?,
                injected => injected,
            };
            self.complete(dock, pair, get16(&entry, 2), status)?;
        }
        Ok(())
    }

    fn complete(&mut self, dock: &mut Dock, pair: usize, command: u16, status: u16) -> Answer<()> {
        let Pair { submission, completion, phase } = &mut self.pairs[pair];
        let mut entry = [0; 16];
        entry[8..10].copy_from_slice(&(submission.head as u16).to_le_bytes());
        entry[10..12].copy_from_slice(&(pair as u16).to_le_bytes());
        entry[12..14].copy_from_slice(&command.to_le_bytes());
        entry[14..].copy_from_slice(&(status << 1 | u16::from(*phase)).to_le_bytes());
        let address = completion.base.checked_add(16 * u64::from(completion.tail));
        let address = address.ok_or_else(|| Refusal::Mistake("completion queue address overflow".into()))?;
        if self.disk.is_some() {
            completion.tail = (completion.tail + 1) % completion.entries;
            *phase ^= completion.tail == 0;
            require(completion.tail != completion.head, "completion queue overflow")?;
        }
        dock.write_memory(address, &entry, true)
    }

    fn admin(&mut self, dock: &mut Dock, entry: &[u8]) -> Answer<u16> {
        let (low, high) = (get32(entry, 40), get32(entry, 44));
        let address = get64(entry, 24);
        match entry[0] {
            6 => {
                let answer = match (low & 0xff, get32(entry, 4)) {
                    (1, _) => self.identify_controller(),
                    (0, 1) if self.disk.is_some() => self.identify_namespace(),
                    (0, _) => return Ok(status::INVALID_NAMESPACE),
                    _ => return Ok(status::INVALID_FIELD),
                };
                dock.write_memory(address, &answer, true)?;
            }
            // Create and delete the I/O queues; both have number 1.
            5 | 1 => {
                let ring = Ring::new(address, (low >> 16) + 1);
                if low & 0xffff != 1 || !(2..=16).contains(&ring.entries) || high & 1 == 0 {
                    return Ok(status::INVALID_QUEUE);
                }
                let pair = &mut self.pairs[1];
                if entry[0] == 5 {
                    pair.completion = ring;
                    pair.phase = true;
                } else if pair.completion.entries == 0 || high >> 16 != 1 {
                    return Ok(status::INVALID_QUEUE);
                } else {
                    pair.submission = ring;
                }
            }
            // Set features: number of queues.
            9 if low & 0xff == 7 => {}
            0 => self.pairs[1].submission = Ring::default(),
            4 => self.pairs[1].completion = Ring::default(),
            _ => return Ok(status::INVALID_OPCODE),
        }
        Ok(status::OK)
    }

    fn identify_controller(&self) -> [u8; PAGE] {
        let mut answer = [0; PAGE];
        let mut text = |at: usize, size: usize, text: &str| {
            answer[at..at + size].fill(b' ');
            answer[at..at + text.len()].copy_from_slice(text.as_bytes());
        };
        text(4, 20, "MODEL-0001");
        text(24, 40, "Modeled NVMe controller");
        text(64, 8, "1.0");
        let mut capacity = 10u128.pow(12);
        if let Some(disk) = &self.disk {
            capacity = disk.len() as u128;
            answer[77] = MDTS;
            answer[512] = 0x66;
            answer[513] = 0x44;
        }
        answer[280..296].copy_from_slice(&capacity.to_le_bytes());
        put32(&mut answer, 516, 1);
        answer
    }

    fn identify_namespace(&self) -> [u8; PAGE] {
        let mut answer = [0; PAGE];
        let blocks = self.blocks().to_le_bytes();
        for at in [0, 8, 16] {
            answer[at..at + 8].copy_from_slice(&blocks);
        }
        put32(&mut answer, 128, BLOCK.ilog2() << 16);
        answer
    }

    fn blocks(&self) -> u64 {
        self.disk.as_ref().map_or(0, |disk| (disk.len() / BLOCK) as u64)
    }

    /// Flush, write and read.
    fn transfer(&mut self, dock: &mut Dock, entry: &[u8]) -> Answer<u16> {
        if get32(entry, 4) != 1 {
            return Ok(status::INVALID_NAMESPACE);
        }
        let (first, blocks) = (get64(entry, 40), u64::from(get16(entry, 48)) + 1);
        match entry[0] {
            0 => return Ok(status::OK),
            1 | 2 => {}
            _ => return Ok(status::INVALID_OPCODE),
        }
        if first.checked_add(blocks).is_none_or(|end| end > self.blocks()) {
            return Ok(status::OUT_OF_RANGE);
        }
        let (mut at, mut left) = (first as usize * BLOCK, blocks as usize * BLOCK);
        if left > PAGE << MDTS {
            return Ok(status::INVALID_FIELD);
        }
        for (address, size) in pages(dock, get64(entry, 24), get64(entry, 32), left)? {
            let disk = self.disk.as_mut().expect("only a controller with a disk gets here");
            if entry[0] == 1 {
                disk[at..at + size].copy_from_slice(&dock.read_memory(address, size)?);
            } else {
                dock.write_memory(address, &disk[at..at + size], true)?;
            }
            at += size;
            left -= size;
        }
        debug_assert_eq!(left, 0);
        Ok(status::OK)
    }
}

/// The pieces of memory that the two PRP entries of a command describe.
fn pages(dock: &mut Dock, first: u64, second: u64, size: usize) -> Answer<Vec<(u64, usize)>> {
    let page = PAGE as u64;
    require(first.is_multiple_of(4), "PRP entry not aligned")?;
    let head = size.min(PAGE - (first % page) as usize);
    let mut pieces = vec![(first, head)];
    let mut left = size - head;
    if left > PAGE {
        // The second entry points to a list. It may begin inside a page and must end there.
        let entries = left.div_ceil(PAGE);
        require(second.is_multiple_of(8) && (second % page) as usize / 8 + entries <= PAGE / 8, "PRP list")?;
        for entry in dock.read_memory(second, 8 * entries)?.as_chunks().0 {
            let size = left.min(PAGE);
            pieces.push((u64::from_le_bytes(*entry), size));
            left -= size;
        }
    } else if left > 0 {
        pieces.push((second, left));
    }
    require(pieces[1..].iter().all(|(address, _)| address.is_multiple_of(page)), "PRP entry not aligned")?;
    Ok(pieces)
}
