// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::bridge::{ACTIVE, BULK_IN, BULK_OUT, UsbSpeed};
use crate::{Bridge, Error, Result, Setup, Ticket, Transport};
use nusb::transfer::{Buffer, Bulk, Completion, ControlIn, ControlOut, ControlType, In, Out, Recipient, TransferError};
use nusb::{DeviceInfo, Endpoint, ErrorKind, Interface, MaybeFuture, Speed};
use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::pin::pin;
use std::str::FromStr;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

const VENDOR: u16 = 0x3801;
const PRODUCT: u16 = 0x0001;
const STANDARD: Duration = Duration::from_secs(1);
/// For the system to end a canceled transfer.
const CANCEL: Duration = Duration::from_secs(5);

/// Place of a dock on USB, written as BUS:ADDRESS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Dock {
    /// USB bus.
    pub bus: u8,
    /// Address on the bus.
    pub address: u8,
}

impl fmt::Display for Dock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.bus, self.address)
    }
}

impl FromStr for Dock {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (bus, address) = text.split_once(':').ok_or(Error::InvalidArgument)?;
        let number = |text: &str| text.trim().parse().map_err(|_| Error::InvalidArgument);
        Ok(Self { bus: number(bus)?, address: number(address)? })
    }
}

impl Dock {
    fn of(info: &DeviceInfo) -> Self {
        #[cfg(target_os = "macos")]
        let bus = (info.location_id() >> 24) as u8;
        #[cfg(target_os = "linux")]
        let bus = info.busnum();
        Self { bus, address: info.device_address() }
    }
}

fn is_dock(info: &DeviceInfo) -> bool {
    info.vendor_id() == VENDOR && info.product_id() == PRODUCT
}

/// Every dock with the open firmware, 3801:0001.
pub fn docks() -> Result<Vec<Dock>> {
    let mut docks: Vec<_> =
        nusb::list_devices().wait().map_err(usb_error)?.filter(is_dock).map(|d| Dock::of(&d)).collect();
    docks.sort_unstable();
    Ok(docks)
}

fn usb_error(error: nusb::Error) -> Error {
    match error.kind() {
        ErrorKind::Disconnected => Error::NoDevice,
        ErrorKind::Busy => Error::Busy,
        ErrorKind::PermissionDenied => Error::AccessDenied,
        ErrorKind::Unsupported => Error::NotSupported,
        _ => Error::Io,
    }
}

/// nusb reports a transfer that ran out of time as canceled.
fn transfer_error(error: TransferError) -> Error {
    match error {
        TransferError::Cancelled => Error::Timeout,
        TransferError::Stall => Error::Stall,
        TransferError::Disconnected => Error::NoDevice,
        _ => Error::Io,
    }
}

fn file_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::PermissionDenied => Error::AccessDenied,
        _ => error.raw_os_error().map_or(Error::Io, Error::Os),
    }
}

/// One program per dock. The lock goes away with the file.
fn lock(dock: Dock) -> Result<File> {
    let path = format!("/tmp/xbridge-{}-{}.lock", dock.bus, dock.address);
    let open = |create: bool| {
        // create_new only if it is missing: Linux refuses O_CREAT to root for the file of another user in /tmp.
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(create)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
    };
    let mut file = open(false);
    for create in [true, false] {
        match &file {
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.kind() == io::ErrorKind::AlreadyExists => {
                file = open(create);
            }
            _ => break,
        }
    }
    let file = file.map_err(file_error)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::Busy),
        Err(TryLockError::Error(e)) => Err(file_error(e)),
    }
}

struct Pipes {
    // In this order: the endpoints go before the interface.
    bulk_in: Endpoint<Bulk, In>,
    bulk_out: Endpoint<Bulk, Out>,
    interface: Interface,
}

struct Usb {
    pipes: Option<Pipes>,
    device: nusb::Device,
    spare_in: Option<Buffer>,
    spare_out: Option<Buffer>,
    tickets: u64,
    _lock: File,
}

impl Usb {
    fn pipes(&mut self) -> Result<&mut Pipes> {
        self.pipes.as_mut().ok_or(Error::NotConfigured)
    }

    fn claim(&mut self) -> Result<()> {
        // SET_CONFIGURATION resets the PCIe bridge in the dock, so only a dock without a configuration gets it.
        if self.device.active_configuration().map_or(0, |c| c.configuration_value()) != 1 {
            self.device.set_configuration(1).wait().map_err(usb_error)?;
        }
        let interface = self.device.claim_interface(0).wait().map_err(usb_error)?;
        self.open_pipes(interface)
    }

    fn open_pipes(&mut self, interface: Interface) -> Result<()> {
        self.pipes = Some(Pipes {
            bulk_in: interface.endpoint(BULK_IN).map_err(usb_error)?,
            bulk_out: interface.endpoint(BULK_OUT).map_err(usb_error)?,
            interface,
        });
        Ok(())
    }
}

/// Wait for the only transfer of an endpoint, or cancel it when the time is up. An error means that the system has not
/// ended it even then; it and its buffer stay with the endpoint, and the session takes no other.
fn finish<D: nusb::transfer::EndpointDirection>(pipe: &mut Endpoint<Bulk, D>, timeout: Duration) -> Result<Completion> {
    if let Some(done) = pipe.wait_next_complete(timeout) {
        return Ok(done);
    }
    pipe.cancel_all();
    pipe.wait_next_complete(CANCEL).ok_or(Error::Timeout)
}

/// Wait for a control request, but not longer than `limit`. The system ends a request whose own time is up; if it does
/// not even do that, nusb keeps the request.
fn within<T>(request: impl Future<Output = std::result::Result<T, TransferError>>, limit: Duration) -> Result<T> {
    struct Unpark(Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(thread::current())).into();
    let mut request = pin!(request);
    let end = Instant::now() + limit;
    loop {
        if let Poll::Ready(done) = request.as_mut().poll(&mut Context::from_waker(&waker)) {
            return done.map_err(transfer_error);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Timeout);
        }
        thread::park_timeout(left);
    }
}

/// A buffer for `len` bytes: the one from the last transfer if it is large enough.
fn buffer<D: nusb::transfer::EndpointDirection>(spare: Option<Buffer>, pipe: &Endpoint<Bulk, D>, len: usize) -> Buffer {
    let mut buffer = spare.filter(|b| b.capacity() >= len).unwrap_or_else(|| pipe.allocate(len));
    buffer.clear();
    buffer
}

fn vendor(setup: Setup) -> Result<()> {
    // Vendor requests to the device are all the firmware has.
    if setup.kind & 0x7f == 0x40 { Ok(()) } else { Err(Error::NotSupported) }
}

fn round_bulk_in(len: usize, max_packet_size: usize) -> Result<usize> {
    if max_packet_size == 0 {
        return Err(Error::Protocol);
    }
    len.checked_next_multiple_of(max_packet_size).ok_or(Error::InvalidArgument)
}

impl Transport for Usb {
    fn control_in(&mut self, setup: Setup, data: &mut [u8], timeout: Duration) -> Result<usize> {
        vendor(setup)?;
        let request = ControlIn {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request: setup.request,
            value: setup.value,
            index: setup.index,
            length: data.len() as u16,
        };
        let answer = within(self.device.control_in(request, timeout).into_future(), timeout + CANCEL)?;
        data.get_mut(..answer.len()).ok_or(Error::Overflow)?.copy_from_slice(&answer);
        Ok(answer.len())
    }

    fn control_out(&mut self, setup: Setup, data: &[u8], timeout: Duration) -> Result<usize> {
        vendor(setup)?;
        let request = ControlOut {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request: setup.request,
            value: setup.value,
            index: setup.index,
            data,
        };
        within(self.device.control_out(request, timeout).into_future(), timeout + CANCEL)?;
        Ok(data.len())
    }

    fn bulk_out(&mut self, _endpoint: u8, data: &[u8], timeout: Duration) -> Result<usize> {
        let spare = self.spare_out.take();
        let pipe = &mut self.pipes()?.bulk_out;
        let mut buffer = buffer(spare, pipe, data.len());
        buffer.extend_from_slice(data);
        pipe.submit(buffer);
        let done = finish(pipe, timeout)?;
        self.spare_out = Some(done.buffer);
        done.status.map_err(transfer_error)?;
        Ok(done.actual_len)
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8], timeout: Duration) -> Result<usize> {
        let ticket = self.submit_in(endpoint, data.len(), timeout)?;
        self.finish_in(ticket, data, timeout)
    }

    fn submit_in(&mut self, _endpoint: u8, len: usize, _timeout: Duration) -> Result<Ticket> {
        let spare = self.spare_in.take();
        let pipe = &mut self.pipes()?.bulk_in;
        if pipe.pending() != 0 {
            return Err(Error::Busy);
        }
        // nusb takes whole packets only. A transfer that ends inside one ends with a short packet.
        let len = round_bulk_in(len, pipe.max_packet_size())?;
        let mut buffer = buffer(spare, pipe, len);
        buffer.set_requested_len(len);
        pipe.submit(buffer);
        self.tickets += 1;
        Ok(Ticket(self.tickets))
    }

    fn finish_in(&mut self, _ticket: Ticket, data: &mut [u8], timeout: Duration) -> Result<usize> {
        let done = finish(&mut self.pipes()?.bulk_in, timeout)?;
        if done.status.is_ok() && done.actual_len == data.len() {
            data.copy_from_slice(&done.buffer[..data.len()]);
        }
        self.spare_in = Some(done.buffer);
        done.status.map_err(transfer_error)?;
        if done.actual_len > data.len() { Err(Error::Overflow) } else { Ok(done.actual_len) }
    }

    fn cancel_in(&mut self, _ticket: Ticket) {
        if let Ok(pipes) = self.pipes() {
            pipes.bulk_in.cancel_all();
            self.spare_in = finish(&mut pipes.bulk_in, Duration::ZERO).ok().map(|done| done.buffer);
        }
    }

    fn set_interface(&mut self) -> Result<()> {
        // nusb refuses it while an endpoint is open.
        let Pipes { bulk_in, bulk_out, interface } = self.pipes.take().ok_or(Error::NotConfigured)?;
        drop((bulk_in, bulk_out));
        interface.set_alt_setting(0).wait().map_err(usb_error)?;
        self.open_pipes(interface)
    }
}

fn speed(info: &DeviceInfo, device: &nusb::Device) -> UsbSpeed {
    // nusb has no value of its own for 20 Gb/s.
    #[cfg(target_os = "linux")]
    if std::fs::read_to_string(info.sysfs_path().join("speed")).is_ok_and(|s| s.trim() == "20000") {
        return UsbSpeed::SuperPlusX2;
    }
    match device.speed().or(info.speed()) {
        Some(Speed::Low) => UsbSpeed::Low,
        Some(Speed::Full) => UsbSpeed::Full,
        Some(Speed::High) => UsbSpeed::High,
        Some(Speed::Super) => UsbSpeed::Super,
        Some(Speed::SuperPlus) => UsbSpeed::SuperPlus,
        _ => UsbSpeed::Unknown,
    }
}

/// The product string, with the requests that libusb sends.
fn product(device: &nusb::Device) -> Result<String> {
    let index = device.device_descriptor().product_string_index().ok_or(Error::Protocol)?;
    let get = |index: u8, language: u16| {
        let request = ControlIn {
            control_type: ControlType::Standard,
            recipient: Recipient::Device,
            request: 6,
            value: 0x300 | u16::from(index),
            index: language,
            length: 255,
        };
        let text = within(device.control_in(request, STANDARD).into_future(), STANDARD + CANCEL)?;
        if text.len() < 4 || text[1] != 3 { Err(Error::Io) } else { Ok(text) }
    };
    let languages = get(0, 0)?;
    let text = get(index.get(), u16::from_le_bytes([languages[2], languages[3]]))?;
    let end = text.len().min(text[0].into());
    let units = text[2..end.max(2)].as_chunks().0.iter().map(|c| u16::from_le_bytes(*c));
    Ok(units.map(|c| u8::try_from(c).ok().filter(u8::is_ascii).map_or('?', char::from)).collect())
}

impl Bridge {
    /// Open the dock at a place on USB if it runs the open firmware. Does not reset or power the slot.
    pub fn open(dock: Dock) -> Result<Self> {
        if !(1..=127).contains(&dock.address) {
            return Err(Error::InvalidArgument);
        }
        let lock = lock(dock)?;
        let mut devices = nusb::list_devices().wait().map_err(usb_error)?;
        let info = devices.find(|d| Dock::of(d) == dock).filter(is_dock).ok_or(Error::NoDevice)?;
        let device = info.open().wait().map_err(usb_error)?;
        let product = product(&device)?;
        if product.len() <= 7 || !product.starts_with("custom ") {
            return Err(Error::Protocol);
        }
        let speed = speed(&info, &device);
        let usb2 = match speed {
            UsbSpeed::Unknown => info.usb_version() < 0x300,
            speed => speed <= UsbSpeed::High,
        };
        let mut usb = Usb { pipes: None, device, spare_in: None, spare_out: None, tickets: 0, _lock: lock };
        // A program that ended inside a bulk transfer leaves the engine active. SET_CONFIGURATION would then
        // reset the PCIe bridge, so leave such a dock alone.
        let mut active = [0];
        let setup = Setup { kind: 0xc0, request: 0xe4, value: ACTIVE, index: 0 };
        if usb.control_in(setup, &mut active, STANDARD)? != 1 || active[0] != 0 {
            return Err(Error::Io);
        }
        usb.claim()?;
        let mut bridge = Self::with_transport(usb, usb2);
        // The claim keeps other programs out, so what is left of a stream belongs to a program that has ended.
        bridge.take_over()?;
        bridge.describe(product, speed);
        Ok(bridge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::task::Waker;

    #[test]
    fn a_request_that_never_ends() {
        let start = Instant::now();
        assert_eq!(
            within(std::future::pending::<std::result::Result<(), _>>(), Duration::from_millis(50)),
            Err(Error::Timeout)
        );
        assert!(start.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn a_request_that_ends_later() {
        let state = Mutex::new((false, None::<Waker>));
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                let mut state = state.lock().unwrap();
                state.0 = true;
                if let Some(waker) = state.1.take() {
                    waker.wake();
                }
            });
            let request = std::future::poll_fn(|context| {
                let mut state = state.lock().unwrap();
                state.1 = Some(context.waker().clone());
                if state.0 { Poll::Ready(Err::<(), _>(TransferError::Stall)) } else { Poll::Pending }
            });
            let start = Instant::now();
            assert_eq!(within(request, Duration::from_secs(60)), Err(Error::Stall));
            assert!(start.elapsed() < Duration::from_secs(30));
        });
    }

    #[test]
    fn round_bulk_in_bounds() {
        assert_eq!(round_bulk_in(0, 1024), Ok(0));
        assert_eq!(round_bulk_in(512, 1024), Ok(1024));
        assert_eq!(round_bulk_in(1024, 1024), Ok(1024));
        assert_eq!(round_bulk_in(512, 0), Err(Error::Protocol));
        assert_eq!(round_bulk_in(0, 0), Err(Error::Protocol));
        assert_eq!(round_bulk_in(usize::MAX, 1024), Err(Error::InvalidArgument));
        assert_eq!(round_bulk_in(usize::MAX - 1022, 1024), Err(Error::InvalidArgument));
    }
}
