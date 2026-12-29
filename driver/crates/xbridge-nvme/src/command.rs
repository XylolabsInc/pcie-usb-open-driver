// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.

/// A submission queue entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Command(pub(crate) [u8; Self::SIZE]);

impl Command {
    pub(crate) const SIZE: usize = 64;

    fn new(operation: u8, namespace: u32) -> Self {
        let mut entry = [0; Self::SIZE];
        entry[0] = operation;
        entry[4..8].copy_from_slice(&namespace.to_le_bytes());
        Self(entry)
    }

    /// Set command dword 10 or one behind it.
    fn dword(mut self, number: usize, value: u32) -> Self {
        self.0[4 * number..][..4].copy_from_slice(&value.to_le_bytes());
        self
    }

    /// Where the data is: the first page, and the second one or a list of all others.
    pub(crate) fn data(mut self, first: u64, others: u64) -> Self {
        self.0[24..32].copy_from_slice(&first.to_le_bytes());
        self.0[32..40].copy_from_slice(&others.to_le_bytes());
        self
    }

    pub(crate) fn number(mut self, number: u16) -> Self {
        self.0[2..4].copy_from_slice(&number.to_le_bytes());
        self
    }

    pub(crate) fn identify_controller() -> Self {
        Self::new(0x06, 0).dword(10, 1)
    }

    pub(crate) fn identify_namespace(namespace: u32) -> Self {
        Self::new(0x06, namespace)
    }

    /// Set the number of I/O queues to one of each kind.
    pub(crate) fn one_queue_pair() -> Self {
        Self::new(0x09, 0).dword(10, 0x07)
    }

    /// Completion queue 1, contiguous and without interrupts.
    pub(crate) fn create_completion_queue(address: u64, entries: u32) -> Self {
        Self::new(0x05, 0).data(address, 0).dword(10, (entries - 1) << 16 | 1).dword(11, 1)
    }

    /// Submission queue 1, contiguous, for completion queue 1.
    pub(crate) fn create_submission_queue(address: u64, entries: u32) -> Self {
        Self::new(0x01, 0).data(address, 0).dword(10, (entries - 1) << 16 | 1).dword(11, 1 << 16 | 1)
    }

    fn transfer(operation: u8, namespace: u32, first: u64, blocks: u32) -> Self {
        Self::new(operation, namespace).dword(10, first as u32).dword(11, (first >> 32) as u32).dword(12, blocks - 1)
    }

    pub(crate) fn read(namespace: u32, first: u64, blocks: u32) -> Self {
        Self::transfer(0x02, namespace, first, blocks)
    }

    pub(crate) fn write(namespace: u32, first: u64, blocks: u32) -> Self {
        Self::transfer(0x01, namespace, first, blocks)
    }

    pub(crate) fn flush(namespace: u32) -> Self {
        Self::new(0x00, namespace)
    }
}
