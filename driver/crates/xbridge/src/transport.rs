// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::{Error, Result};
use std::time::Duration;

/// The fixed fields of a USB control request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    /// bmRequestType
    pub kind: u8,
    /// bRequest
    pub request: u8,
    /// wValue
    pub value: u16,
    /// wIndex
    pub index: u16,
}

/// A bulk read that a [`Transport`] has accepted. The number belongs to the transport.
#[derive(Debug, PartialEq, Eq)]
pub struct Ticket(pub u64);

/// The USB side of a session: a real dock, the software model or another USB stack.
///
/// Each call returns the number of bytes that went over USB; the session compares it with what it asked for. After an
/// error or a short transfer the content of `data` is undefined.
pub trait Transport: Send {
    /// Control request with a data stage to the host.
    fn control_in(&mut self, setup: Setup, data: &mut [u8], timeout: Duration) -> Result<usize>;
    /// Control request with a data stage to the dock, or without one if `data` is empty.
    fn control_out(&mut self, setup: Setup, data: &[u8], timeout: Duration) -> Result<usize>;
    /// Bulk transfer to the dock.
    fn bulk_out(&mut self, endpoint: u8, data: &[u8], timeout: Duration) -> Result<usize>;
    /// Bulk transfer to the host.
    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8], timeout: Duration) -> Result<usize>;
    /// Start a bulk transfer to the host and return at once. The time limit runs from
    /// [`finish_in`](Self::finish_in) on.
    fn submit_in(&mut self, endpoint: u8, len: usize, timeout: Duration) -> Result<Ticket>;
    /// Wait for the transfer, or cancel it when the time is up. Writes to `data` only if all of it arrived.
    fn finish_in(&mut self, ticket: Ticket, data: &mut [u8], timeout: Duration) -> Result<usize>;
    /// Cancel the transfer. Returns when it is over, or after a few seconds if the system does not end it. The session
    /// starts no other bulk transfer after it.
    fn cancel_in(&mut self, ticket: Ticket);

    /// Select alternate setting 0 of the interface again, with a standard request that sets the bulk endpoints back in the
    /// dock and in the system. No transfer waits. Only [`Bridge::take_over`](crate::Bridge::take_over) needs it.
    fn set_interface(&mut self) -> Result<()> {
        Err(Error::NotSupported)
    }
}
