// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! The functions of `driver/include/xbridge.h`, which also has their description.
//!
//! # Safety
//!
//! Every pointer is null or valid for the size that the header gives it, and an `xb` comes from one of the open
//! functions and is not used after `xb_close`.
#![allow(clippy::missing_safety_doc, missing_docs)]

mod callbacks;
mod errors;

use callbacks::{Callbacks, xb_transport};
#[cfg(not(feature = "usb"))]
use errors::code;
pub use errors::status;
use libc::{EDEADLK, EINVAL, EPERM, c_char, c_int, c_uint, c_void, size_t};
use std::ffi::CString;
use std::ptr::{null_mut, without_provenance_mut};
use std::slice;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use xbridge::{Bar, Bridge, BulkRead, DmaConfig, Error, Function, HALF, Packet, Result, Trigger};

/// A session as C sees it. Calls from several threads take turns.
#[allow(non_camel_case_types)]
pub struct xb {
    bridge: Mutex<Bridge>,
    /// The thread inside a call, so that a transport that calls back gets an error and no deadlock.
    owner: AtomicU64,
    /// The bulk read that waits for the device.
    read: Mutex<Option<Read>>,
    product: CString,
    speed: c_int,
}

fn thread() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local!(static NUMBER: u64 = NEXT.fetch_add(1, Ordering::Relaxed));
    NUMBER.with(|number| *number)
}

impl xb {
    fn new(bridge: Bridge) -> Box<Self> {
        let product = CString::new(bridge.product()).unwrap_or_default();
        let speed = bridge.speed() as c_int;
        Box::new(Self { bridge: Mutex::new(bridge), owner: AtomicU64::new(0), read: Mutex::new(None), product, speed })
    }

    fn read(&self) -> MutexGuard<'_, Option<Read>> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run a call with the session locked. -EDEADLK from inside another call.
    pub fn call(&self, f: impl FnOnce(&mut Bridge) -> c_int) -> c_int {
        if self.owner.load(Ordering::Relaxed) == thread() {
            return -EDEADLK;
        }
        let mut bridge = self.bridge.lock().unwrap_or_else(PoisonError::into_inner);
        self.owner.store(thread(), Ordering::Relaxed);
        let result = f(&mut bridge);
        self.owner.store(0, Ordering::Relaxed);
        result
    }
}

/// Run a call on a session, or return -EINVAL without one.
pub unsafe fn with(b: *mut xb, f: impl FnOnce(&mut Bridge) -> Result<()>) -> c_int {
    unsafe { b.as_ref() }.map_or(-EINVAL, |b| b.call(|bridge| status(f(bridge))))
}

/// A buffer of C. Null is fine if the size is 0.
pub unsafe fn input<'a>(data: *const c_void, size: size_t) -> Result<&'a [u8]> {
    match (data.is_null(), size) {
        (_, 0) => Ok(&[]),
        (true, _) => Err(Error::InvalidArgument),
        (false, _) if isize::try_from(size).is_err() => Err(Error::InvalidArgument),
        (false, _) => Ok(unsafe { slice::from_raw_parts(data.cast(), size) }),
    }
}

/// Give C the bytes that `f` puts into a buffer, if it succeeds. The memory of C may be uninitialized, so `f` never sees
/// it, and after an error it is as before.
pub unsafe fn output(data: *mut c_void, size: size_t, f: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<()> {
    if data.is_null() && size != 0 || isize::try_from(size).is_err() {
        return Err(Error::InvalidArgument);
    }
    let mut own = zeroed(size)?;
    f(&mut own)?;
    if size != 0 {
        unsafe { data.cast::<u8>().copy_from_nonoverlapping(own.as_ptr(), size) };
    }
    Ok(())
}

fn zeroed(size: size_t) -> Result<Vec<u8>> {
    let mut own = Vec::new();
    own.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
    own.resize(size, 0);
    Ok(own)
}

fn bus(number: c_uint) -> Result<u8> {
    u8::try_from(number).map_err(|_| Error::InvalidArgument)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_open_transport(
    io: *const xb_transport,
    user: *mut c_void,
    usb2: c_int,
    out: *mut *mut xb,
) -> c_int {
    if out.is_null() || io.is_null() {
        return -EINVAL;
    }
    let Some(callbacks) = Callbacks::new(unsafe { &*io }, user) else { return -EINVAL };
    unsafe { *out = Box::into_raw(xb::new(Bridge::with_transport(callbacks, usb2 != 0))) };
    0
}

#[cfg(feature = "usb")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_usb_find(index: c_uint, bus: *mut c_uint, address: *mut c_uint) -> c_int {
    if bus.is_null() || address.is_null() {
        return -EINVAL;
    }
    let found = xbridge::docks().and_then(|docks| docks.get(index as usize).copied().ok_or(Error::NoDevice));
    status(found.map(|dock| unsafe {
        *bus = dock.bus.into();
        *address = dock.address.into();
    }))
}

#[cfg(not(feature = "usb"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_usb_find(_index: c_uint, _bus: *mut c_uint, _address: *mut c_uint) -> c_int {
    code(Error::NotSupported)
}

#[cfg(feature = "usb")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_usb_open(bus: c_uint, address: c_uint, out: *mut *mut xb) -> c_int {
    let (Ok(bus), Ok(address), false) = (u8::try_from(bus), u8::try_from(address), out.is_null()) else {
        return -EINVAL;
    };
    unsafe { *out = std::ptr::null_mut() };
    status(Bridge::open(xbridge::Dock { bus, address }).map(|bridge| {
        unsafe { *out = Box::into_raw(xb::new(bridge)) };
    }))
}

#[cfg(not(feature = "usb"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_usb_open(_bus: c_uint, _address: c_uint, out: *mut *mut xb) -> c_int {
    if !out.is_null() {
        unsafe { *out = std::ptr::null_mut() };
    }
    code(Error::NotSupported)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_close(b: *mut xb) {
    if !b.is_null() {
        drop(unsafe { Box::from_raw(b) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_product(b: *const xb) -> *const c_char {
    unsafe { b.as_ref() }.map_or(c"".as_ptr(), |b| b.product.as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_speed(b: *const xb) -> c_int {
    unsafe { b.as_ref() }.map_or(0, |b| b.speed)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_set_timeout(b: *mut xb, milliseconds: c_uint) -> c_int {
    unsafe { with(b, |bridge| bridge.set_timeout(Duration::from_millis(milliseconds.into()))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_xdata_read(b: *mut xb, bank: u8, address: u16, data: *mut c_void, size: size_t) -> c_int {
    unsafe {
        with(b, |bridge| {
            if size > 0x1_0000 - usize::from(address) {
                return Err(Error::InvalidArgument);
            }
            output(data, size, |data| bridge.xdata_read(bank, address, data))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_xdata_write(
    b: *mut xb,
    bank: u8,
    address: u16,
    data: *const c_void,
    size: size_t,
) -> c_int {
    unsafe { with(b, |bridge| bridge.xdata_write(bank, address, input(data, size)?)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_power(b: *mut xb, on: c_int, allow_reset: c_int) -> c_int {
    if b.is_null() {
        return -EINVAL;
    }
    if allow_reset == 0 {
        return -EPERM;
    }
    unsafe { with(b, |bridge| bridge.reset_slot(on != 0)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_tlp(b: *mut xb, kind: u8, address: u64, value: *mut u32, size: c_uint) -> c_int {
    let packet = match kind {
        0x04 => Packet::ConfigRead0,
        0x05 => Packet::ConfigRead1,
        0x44 => Packet::ConfigWrite0,
        0x45 => Packet::ConfigWrite1,
        0x20 => Packet::MemoryRead,
        0x60 => Packet::MemoryWrite,
        _ => return -EINVAL,
    };
    if value.is_null() {
        return -EINVAL;
    }
    // Only a write reads the word, and only a read changes it.
    let writes = packet.writes();
    unsafe {
        with(b, |bridge| {
            let word = if writes { value.read() } else { 0 };
            let answer = bridge.packet(packet, address, word, size as usize)?;
            if !writes {
                value.write(answer);
            }
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_mem_read(b: *mut xb, address: u64, data: *mut c_void, size: size_t) -> c_int {
    unsafe {
        with(b, |bridge| {
            if !address.is_multiple_of(4) || !size.is_multiple_of(4) || address.checked_add(size as u64).is_none() {
                return Err(Error::InvalidArgument);
            }
            output(data, size, |data| bridge.read(address, data))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_mem_write(b: *mut xb, address: u64, data: *const c_void, size: size_t) -> c_int {
    unsafe { with(b, |bridge| bridge.write(address, input(data, size)?)) }
}

fn function(bus: c_uint, device: c_uint, function: c_uint) -> Result<Function> {
    let number = |n: c_uint| u8::try_from(n).map_err(|_| Error::InvalidArgument);
    Ok(Function { bus: number(bus)?, device: number(device)?, function: number(function)? })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_cfg_read(
    b: *mut xb,
    bus: c_uint,
    dev: c_uint,
    fun: c_uint,
    register: c_uint,
    size: c_uint,
    value: *mut u32,
) -> c_int {
    if value.is_null() {
        return -EINVAL;
    }
    unsafe {
        with(b, |bridge| {
            value.write(bridge.config_read(function(bus, dev, fun)?, register, size as usize)?);
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_cfg_write(
    b: *mut xb,
    bus: c_uint,
    dev: c_uint,
    fun: c_uint,
    register: c_uint,
    size: c_uint,
    value: u32,
) -> c_int {
    unsafe { with(b, |bridge| bridge.config_write(function(bus, dev, fun)?, register, value, size as usize)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_route(b: *mut xb, endpoint: c_uint) -> c_int {
    unsafe { with(b, |bridge| bridge.pcie_route(bus(endpoint)?)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_find(b: *mut xb, endpoint: *mut c_uint) -> c_int {
    if endpoint.is_null() {
        return -EINVAL;
    }
    unsafe {
        with(b, |bridge| {
            endpoint.write(bridge.pcie_find()?.into());
            Ok(())
        })
    }
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct xb_bar {
    address: u64,
    size: u64,
    flags: u32,
    index: c_uint,
}

impl From<Bar> for xb_bar {
    fn from(bar: Bar) -> Self {
        Self { address: bar.address, size: bar.size, flags: bar.flags, index: bar.index.into() }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_bars(b: *mut xb, number: c_uint, bars: *mut [xb_bar; 6]) -> c_int {
    if bars.is_null() {
        return -EINVAL;
    }
    unsafe {
        with(b, |bridge| {
            bars.write(bridge.pcie_bars(bus(number)?)?.map(xb_bar::from));
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_assign(
    b: *mut xb,
    number: c_uint,
    bars: *mut [xb_bar; 6],
    memory: u64,
    prefetch: u64,
) -> c_int {
    if bars.is_null() {
        return -EINVAL;
    }
    let bars = bars.cast::<xb_bar>();
    unsafe {
        with(b, |bridge| {
            // The caller may have set only the size, and the flags of those BARs that have one.
            let mut own = [Bar::default(); 6];
            let mut i = 0;
            while i < own.len() {
                let bar = bars.add(i);
                own[i].size = (&raw const (*bar).size).read();
                if own[i].size != 0 {
                    own[i].flags = (&raw const (*bar).flags).read();
                }
                // The upper half of a 64-bit address has no BAR of its own.
                i += if own[i].is_memory() && own[i].flags & 6 == 4 { 2 } else { 1 };
            }
            bridge.pcie_assign(bus(number)?, &mut own, memory, prefetch)?;
            for (i, own) in own.iter().enumerate().filter(|(_, own)| own.is_memory()) {
                (&raw mut (*bars.add(i)).address).write(own.address);
            }
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_master(b: *mut xb, number: c_uint, on: c_int) -> c_int {
    unsafe { with(b, |bridge| bridge.pcie_master(bus(number)?, on != 0)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_pcie_capability(
    b: *mut xb,
    number: c_uint,
    id: c_uint,
    extended: c_int,
    offset: *mut c_uint,
) -> c_int {
    if offset.is_null() || b.is_null() {
        return -EINVAL;
    }
    unsafe {
        offset.write(0);
        with(b, |bridge| {
            let bus = bus(number)?;
            offset.write(if extended != 0 {
                bridge.pcie_extended_capability(bus, id)?
            } else {
                bridge.pcie_capability(bus, id)?
            });
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_sram_write(b: *mut xb, offset: c_uint, data: *const c_void, size: size_t) -> c_int {
    unsafe { with(b, |bridge| bridge.sram_write(offset as usize, input(data, size)?)) }
}

/// A bulk read between start and finish.
struct Read {
    /// A number and not an address, so that a cookie from an earlier read is noticed.
    cookie: usize,
    read: BulkRead,
    data: *mut c_void,
    size: size_t,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_sram_read_start(
    b: *mut xb,
    offset: c_uint,
    data: *mut c_void,
    size: size_t,
    cookie: *mut *mut c_void,
) -> c_int {
    static NEXT: Mutex<usize> = Mutex::new(1);
    if b.is_null() || data.is_null() || cookie.is_null() || size > HALF {
        return -EINVAL;
    }
    unsafe {
        with(b, |bridge| {
            // The cookie of the read that waits may be in the same place.
            if (*b).read().is_none() {
                cookie.write(null_mut());
            }
            let mut next = NEXT.lock().unwrap_or_else(PoisonError::into_inner);
            let number = *next;
            *next = number.checked_add(1).ok_or(Error::Overflow)?;
            drop(next);
            let read = bridge.sram_read_start(offset as usize, size)?;
            *(*b).read() = Some(Read { cookie: number, read, data, size });
            cookie.write(without_provenance_mut(number));
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_sram_read_finish(b: *mut xb, cookie: *mut c_void, size: size_t) -> c_int {
    if b.is_null() || cookie.is_null() {
        return -EINVAL;
    }
    unsafe {
        with(b, |bridge| {
            let mut read = (*b).read();
            let of_cookie = |read: &&mut Read| read.cookie == cookie.addr();
            let waiting = read.as_mut().filter(of_cookie).ok_or(Error::InvalidArgument)?;
            // Without memory the read goes on waiting, and the cookie stays good.
            let mut own = zeroed(waiting.size)?;
            let Some(waiting) = read.take() else { return Err(Error::InvalidArgument) };
            if size != waiting.size {
                bridge.sram_read_cancel(waiting.read);
                return Err(Error::Io);
            }
            bridge.sram_read_finish(waiting.read, &mut own)?;
            waiting.data.cast::<u8>().copy_from_nonoverlapping(own.as_ptr(), size);
            Ok(())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_fence_wait(b: *mut xb, expected: u32, milliseconds: c_uint) -> c_int {
    unsafe { with(b, |bridge| bridge.fence_wait(expected, Duration::from_millis(milliseconds.into()))) }
}

#[allow(non_camel_case_types)]
#[repr(C)]
pub struct xb_dma_config {
    registers: u64,
    register_bytes: u64,
    lists_bar: u64,
    lists_device: u64,
    lists_bytes: u64,
    scratch_device: u64,
    trigger: c_int,
    channel: c_uint,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_dma_configure(b: *mut xb, config: *const xb_dma_config) -> c_int {
    let Some(config) = (unsafe { config.as_ref() }) else { return -EINVAL };
    let trigger = match config.trigger {
        0 => Trigger::Dword,
        1 => Trigger::NvmePhase,
        _ => return -EINVAL,
    };
    let own = DmaConfig {
        registers: config.registers,
        register_bytes: config.register_bytes,
        lists_bar: config.lists_bar,
        lists_device: config.lists_device,
        lists_bytes: config.lists_bytes,
        scratch_device: config.scratch_device,
        trigger,
        channel: config.channel,
    };
    unsafe { with(b, |bridge| bridge.dma_configure(&own)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xb_dma_copy(
    b: *mut xb,
    direction: c_int,
    device: u64,
    host: *mut c_void,
    size: size_t,
) -> c_int {
    unsafe {
        with(b, |bridge| match direction {
            0 => bridge.dma_write(device, input(host, size)?),
            1 => {
                if device.checked_add(size as u64).is_none() {
                    return Err(Error::InvalidArgument);
                }
                output(host, size, |data| bridge.dma_read(device, data))
            }
            _ => Err(Error::InvalidArgument),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xbridge::{Setup, Ticket, Transport};

    struct Dummy;
    impl Transport for Dummy {
        fn control_in(&mut self, _: Setup, _: &mut [u8], _: Duration) -> Result<usize> {
            Err(Error::Io)
        }
        fn control_out(&mut self, _: Setup, _: &[u8], _: Duration) -> Result<usize> {
            Err(Error::Io)
        }
        fn bulk_out(&mut self, _: u8, _: &[u8], _: Duration) -> Result<usize> {
            Err(Error::Io)
        }
        fn bulk_in(&mut self, _: u8, _: &mut [u8], _: Duration) -> Result<usize> {
            Err(Error::Io)
        }
        fn submit_in(&mut self, _: u8, _: usize, _: Duration) -> Result<Ticket> {
            Err(Error::Io)
        }
        fn finish_in(&mut self, _: Ticket, _: &mut [u8], _: Duration) -> Result<usize> {
            Err(Error::Io)
        }
        fn cancel_in(&mut self, _: Ticket) {}
    }

    #[test]
    fn read_bounds_reject_before_allocation() {
        let b = Box::into_raw(xb::new(Bridge::with_transport(Dummy, false)));
        let mut buf = [0u8; 16];
        let ptr = buf.as_mut_ptr().cast();
        unsafe {
            assert_eq!(xb_xdata_read(b, 0, 0xffff, null_mut(), 0), 0);
            assert_eq!(xb_xdata_read(b, 0, 0xfff0, ptr, 1 << 30), -EINVAL);
            assert_eq!(xb_xdata_read(b, 0, 0, ptr, usize::MAX), -EINVAL);
            assert_eq!(xb_mem_read(b, 0, null_mut(), 0), 0);
            assert_eq!(xb_mem_read(b, u64::MAX - 3, ptr, 1 << 30), -EINVAL);
            assert_eq!(xb_mem_read(b, 0, ptr, usize::MAX), -EINVAL);
            assert_eq!(xb_mem_read(b, 1, ptr, 1 << 30), -EINVAL);
            assert_eq!(xb_dma_copy(b, 1, 0, null_mut(), 0), 0);
            assert_eq!(xb_dma_copy(b, 1, u64::MAX - 3, ptr, 1 << 30), -EINVAL);
            assert_eq!(xb_dma_copy(b, 1, 0, ptr, usize::MAX), -EINVAL);
            xb_close(b);
        }
    }
}
