// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! A transport made of C functions.
use crate::errors::error;
use libc::{c_int, c_uint, c_void, size_t};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::time::Duration;
use xbridge::{Error, Result, Setup, Ticket, Transport};

type Control = unsafe extern "C" fn(*mut c_void, u8, u8, u16, u16, *mut c_void, u16, c_uint) -> c_int;
type Bulk = unsafe extern "C" fn(*mut c_void, u8, *mut c_void, size_t, *mut size_t, c_uint) -> c_int;
type Submit = unsafe extern "C" fn(*mut c_void, u8, *mut c_void, size_t, *mut *mut c_void, c_uint) -> c_int;
type Finish = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut size_t, c_uint) -> c_int;
type Cancel = unsafe extern "C" fn(*mut c_void, *mut c_void);
type Close = unsafe extern "C" fn(*mut c_void);

#[allow(non_camel_case_types)]
#[repr(C)]
pub struct xb_transport {
    control: Option<Control>,
    bulk: Option<Bulk>,
    submit: Option<Submit>,
    finish: Option<Finish>,
    cancel: Option<Cancel>,
    close: Option<Close>,
}

struct Read {
    cookie: *mut c_void,
    buffer: Vec<u8>,
}

pub(crate) struct Callbacks {
    user: *mut c_void,
    control: Control,
    bulk: Bulk,
    submit: Submit,
    finish: Finish,
    cancel: Cancel,
    close: Option<Close>,
    reads: HashMap<u64, Read>,
    tickets: u64,
}

// The caller of xb_open_transport has to provide functions that work from every thread that uses the session.
unsafe impl Send for Callbacks {}

impl Callbacks {
    /// None if a function other than close is missing.
    pub(crate) fn new(io: &xb_transport, user: *mut c_void) -> Option<Self> {
        Some(Self {
            user,
            control: io.control?,
            bulk: io.bulk?,
            submit: io.submit?,
            finish: io.finish?,
            cancel: io.cancel?,
            close: io.close,
            reads: HashMap::new(),
            tickets: 0,
        })
    }

    fn request(&self, setup: Setup, data: *mut u8, size: usize, timeout: Duration) -> Result<usize> {
        let Setup { kind, request, value, index } = setup;
        // SAFETY: data is valid for size bytes, and the functions belong to user.
        let n = unsafe {
            (self.control)(self.user, kind, request, value, index, data.cast(), size as u16, milliseconds(timeout))
        };
        usize::try_from(n).map_err(|_| error(n))
    }

    fn transfer(&self, endpoint: u8, data: *mut u8, size: usize, timeout: Duration) -> Result<usize> {
        let mut actual = 0;
        // SAFETY: as above.
        let status = unsafe { (self.bulk)(self.user, endpoint, data.cast(), size, &mut actual, milliseconds(timeout)) };
        if status == 0 { Ok(actual) } else { Err(error(status)) }
    }
}

fn milliseconds(timeout: Duration) -> c_uint {
    timeout.as_millis() as c_uint
}

impl Transport for Callbacks {
    fn control_in(&mut self, setup: Setup, data: &mut [u8], timeout: Duration) -> Result<usize> {
        self.request(setup, data.as_mut_ptr(), data.len(), timeout)
    }

    fn control_out(&mut self, setup: Setup, data: &[u8], timeout: Duration) -> Result<usize> {
        // The function only reads the data of a request in this direction.
        let pointer = if data.is_empty() { null_mut() } else { data.as_ptr().cast_mut() };
        self.request(setup, pointer, data.len(), timeout)
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8], timeout: Duration) -> Result<usize> {
        self.transfer(endpoint, data.as_ptr().cast_mut(), data.len(), timeout)
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8], timeout: Duration) -> Result<usize> {
        self.transfer(endpoint, data.as_mut_ptr(), data.len(), timeout)
    }

    fn submit_in(&mut self, endpoint: u8, len: usize, timeout: Duration) -> Result<Ticket> {
        let mut read = Read { cookie: null_mut(), buffer: vec![0; len] };
        let (data, ms) = (read.buffer.as_mut_ptr().cast(), milliseconds(timeout));
        // SAFETY: the buffer stays where it is until finish or cancel has returned.
        let status = unsafe { (self.submit)(self.user, endpoint, data, len, &mut read.cookie, ms) };
        if status != 0 {
            return Err(error(status));
        }
        self.tickets += 1;
        self.reads.insert(self.tickets, read);
        Ok(Ticket(self.tickets))
    }

    fn finish_in(&mut self, ticket: Ticket, data: &mut [u8], timeout: Duration) -> Result<usize> {
        let read = self.reads.remove(&ticket.0).ok_or(Error::InvalidArgument)?;
        let mut actual = 0;
        // SAFETY: the cookie comes from submit and is used once.
        let status = unsafe { (self.finish)(self.user, read.cookie, &mut actual, milliseconds(timeout)) };
        if status != 0 {
            return Err(error(status));
        }
        if actual == data.len() && actual == read.buffer.len() {
            data.copy_from_slice(&read.buffer);
        }
        Ok(actual)
    }

    fn cancel_in(&mut self, ticket: Ticket) {
        if let Some(read) = self.reads.remove(&ticket.0) {
            // SAFETY: as above.
            unsafe { (self.cancel)(self.user, read.cookie) };
        }
    }
}

impl Drop for Callbacks {
    fn drop(&mut self) {
        for (_, read) in self.reads.drain() {
            // SAFETY: as above.
            unsafe { (self.cancel)(self.user, read.cookie) };
        }
        if let Some(close) = self.close {
            // SAFETY: nothing uses user after this.
            unsafe { close(self.user) };
        }
    }
}
