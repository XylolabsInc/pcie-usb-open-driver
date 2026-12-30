// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! The software model with the callbacks of `xb_transport`, so that compare.py can put it beside the Python one.
//!
//! # Safety
//!
//! compare.py is the only caller. Every pointer is valid for the size beside it.
#![allow(clippy::missing_safety_doc, missing_docs)]

use libc::{c_char, c_int, c_uint, size_t};
use std::collections::HashMap;
use std::ffi::CStr;
use std::slice;
use xbridge::{Error, Setup, Trigger};
use xbridge_model::{Event, Model, Options};

pub struct Side {
    model: Model,
    /// Buffers of the bulk reads that wait.
    reads: HashMap<u64, (*mut u8, usize)>,
    text: String,
}

fn code(error: Error) -> c_int {
    -match error {
        Error::Io => libc::EIO,
        Error::Timeout => libc::ETIMEDOUT,
        Error::Protocol => libc::EPROTO,
        other => panic!("the model does not return {other:?}"),
    }
}

/// kind: 0 accelerator, 1 NVMe with identify only
#[unsafe(no_mangle)]
pub extern "C" fn model_new(kind: c_int, usb2: c_int, dram_size: size_t, phase: c_int, bus: c_int) -> *mut Side {
    let trigger = if phase != 0 { Trigger::NvmePhase } else { Trigger::Dword };
    let options = Options { usb2: usb2 != 0, dram_size, trigger, endpoint_bus: bus as u8 };
    let model = if kind == 0 { Model::with_options(options) } else { Model::nvme() };
    Box::into_raw(Box::new(Side { model, reads: HashMap::new(), text: String::new() }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_free(side: *mut Side) {
    drop(unsafe { Box::from_raw(side) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_control(
    side: *mut Side,
    kind: u8,
    request: u8,
    value: u16,
    index: u16,
    data: *mut u8,
    size: u16,
    _milliseconds: c_uint,
) -> c_int {
    let mut dock = unsafe { &*side }.model.lock();
    let setup = Setup { kind, request, value, index };
    let size = usize::from(size);
    let result = if kind & 0x80 != 0 {
        let data = if size == 0 { &mut [] } else { unsafe { slice::from_raw_parts_mut(data, size) } };
        dock.control_in(setup, data)
    } else {
        let data = if size == 0 { &[] } else { unsafe { slice::from_raw_parts(data, size) } };
        dock.control_out(setup, data)
    };
    result.map_or_else(code, |n| n as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_bulk(
    side: *mut Side,
    endpoint: u8,
    data: *mut u8,
    size: size_t,
    actual: *mut size_t,
    _milliseconds: c_uint,
) -> c_int {
    if side.is_null() || actual.is_null() || size != 0 && (data.is_null() || isize::try_from(size).is_err()) {
        if !actual.is_null() {
            unsafe { *actual = 0 };
        }
        return -libc::EINVAL;
    }
    let mut dock = unsafe { &*side }.model.lock();
    let result = if endpoint & 0x80 != 0 {
        let data = if size == 0 { &mut [] } else { unsafe { slice::from_raw_parts_mut(data, size) } };
        dock.bulk_in(endpoint, data)
    } else {
        let data = if size == 0 { &[] } else { unsafe { slice::from_raw_parts(data, size) } };
        dock.bulk_out(endpoint, data)
    };
    unsafe { *actual = result.unwrap_or(0) };
    result.map_or_else(code, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_submit(
    side: *mut Side,
    endpoint: u8,
    data: *mut u8,
    size: size_t,
    cookie: *mut size_t,
    _milliseconds: c_uint,
) -> c_int {
    let side = unsafe { &mut *side };
    let ticket = side.model.lock().submit(endpoint, size);
    side.reads.insert(ticket, (data, size));
    unsafe { *cookie = ticket as size_t };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_finish(side: *mut Side, cookie: size_t, actual: *mut size_t, ms: c_uint) -> c_int {
    let (data, size) = unsafe { &mut *side }.reads.remove(&(cookie as u64)).expect("a cookie of model_submit");
    let (endpoint, _) = unsafe { &*side }.model.lock().take_pending(cookie as u64).expect("the same");
    unsafe { model_bulk(side, endpoint, data, size, actual, ms) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_cancel(side: *mut Side, cookie: size_t) {
    let side = unsafe { &mut *side };
    side.reads.remove(&(cookie as u64));
    side.model.lock().cancel(cookie as u64);
}

/// Set a fault by the name that the Python model has for it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_set(side: *mut Side, name: *const c_char, value: c_int) {
    let mut dock = unsafe { &*side }.model.lock();
    let faults = &mut dock.faults;
    let on = value != 0;
    match unsafe { CStr::from_ptr(name) }.to_str().unwrap() {
        "completion_status" => faults.completion_status = value as u8,
        "firmware_status" => faults.firmware_status = value as u8,
        "short_next" => faults.short_next = on,
        "short_bulk_next" => faults.short_bulk_next = on,
        "short_in_next" => faults.short_in_next = on,
        "timeout_next" => faults.timeout_next = on,
        "stall_dma" => faults.stall_dma = on,
        "abort_dma" => faults.abort_dma = on,
        "stopped_with_residual" => faults.stopped_with_residual = on,
        "link_down" => faults.link_down = on,
        "fail_doorbell" => faults.fail_doorbell = on,
        "starting" => faults.starting = value as u32,
        "status" => faults.nvme_status = value as u16,
        "silent" => faults.nvme_silent = on,
        other => panic!("no fault {other}"),
    }
}

/// Write as the device does it. Returns 0 if the model lets it through.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_device_write(side: *mut Side, address: u64, data: *const u8, size: size_t) -> c_int {
    if side.is_null() || size != 0 && (data.is_null() || isize::try_from(size).is_err()) {
        return 1;
    }
    let data = if size == 0 { &[] } else { unsafe { slice::from_raw_parts(data, size) } };
    unsafe { &*side }.model.lock().device_write(address, data).is_err().into()
}

/// A piece of the model's memory, valid until the next request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_memory(side: *mut Side, part: c_int, number: c_int, size: *mut size_t) -> *mut u8 {
    if side.is_null() || size.is_null() {
        return std::ptr::null_mut();
    }
    let mut dock = unsafe { &*side }.model.lock();
    let number = usize::try_from(number).ok();
    let memory = match part {
        0 => Some(&mut dock.sram),
        1 => Some(&mut dock.sys),
        2 => Some(&mut dock.cq),
        3 => Some(&mut dock.dram),
        4 => number.and_then(|n| dock.xdata.get_mut(n)),
        5 => number.and_then(|n| dock.config.get_mut(n)),
        6 => number.and_then(|n| dock.bars.get_mut(n)),
        _ => None,
    };
    let Some(memory) = memory else {
        unsafe { *size = 0 };
        return std::ptr::null_mut();
    };
    unsafe { *size = memory.len() };
    memory.as_mut_ptr()
}

/// The log as Python prints it.
fn row(event: &Event) -> String {
    let python = |flag: bool| if flag { "True" } else { "False" };
    match *event {
        Event::Control { setup: Setup { kind, request, value, index }, size } => {
            format!("('control', {kind}, {request}, {value}, {index}, {size})")
        }
        Event::Bulk { endpoint, size } => format!("('bulk', {endpoint}, {size})"),
        Event::Submit { endpoint, size } => format!("('submit', {endpoint}, {size})"),
        Event::Cancel => "('cancel',)".into(),
        Event::DmaStart { read, channel } => format!("('dma_start', {}, {channel})", python(read)),
        Event::DmaDone { read, channel } => format!("('dma_done', {}, {channel})", python(read)),
        Event::DmaStop { read, channel } => format!("('dma_stop', {}, {channel})", python(read)),
        Event::Trigger(Trigger::Dword) => "('trigger', 'dword')".into(),
        Event::Trigger(Trigger::NvmePhase) => "('trigger', 'phase')".into(),
    }
}

/// Log, errors and what is armed, as one text. Valid until the next call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn model_text(side: *mut Side, size: *mut size_t) -> *const u8 {
    let side = unsafe { &mut *side };
    let dock = side.model.lock();
    let mut lines: Vec<_> = dock.log.iter().map(row).collect();
    lines.extend(dock.errors.iter().cloned());
    lines.push(format!("{} {} {}", dock.is_streaming() as u8, dock.is_armed() as u8, dock.pending()));
    drop(dock);
    side.text = lines.join("\n");
    unsafe { *size = side.text.len() };
    side.text.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn ffi_handles_zero_null_oversized_and_bad_index() {
        let side = model_new(0, 0, 4096, 0, 2);
        let mut actual = 99;
        let mut byte = 0u8;
        let mut size = 99;
        unsafe {
            assert_eq!(model_bulk(side, 2, null_mut(), 0, &mut actual, 1000), -libc::EPROTO);
            assert_eq!(actual, 0);
            assert_eq!(model_bulk(side, 0x81, null_mut(), 0, &mut actual, 1000), -libc::EPROTO);
            assert_eq!(model_bulk(side, 2, &mut byte, usize::MAX, &mut actual, 1000), -libc::EINVAL);
            assert_eq!(actual, 0);
            assert_eq!(model_device_write(side, 0x20_0000, null(), 0), 0);
            assert_eq!(model_device_write(side, 0x20_0000, &byte, usize::MAX), 1);
            assert_eq!(model_device_write(side, u64::MAX, &byte, 1), 1);
            assert!(model_memory(side, 4, 99, &mut size).is_null());
            assert_eq!(size, 0);
            assert!(model_memory(side, 5, -1, &mut size).is_null());
            assert!(model_memory(side, 99, 0, &mut size).is_null());
            model_free(side);
        }
    }
}
