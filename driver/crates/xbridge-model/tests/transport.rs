// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Transport, PCIe setup and device discovery against the software model.
use xbridge::{Bar, Bridge, Device, Error, HALF, MMIO_BASE, PREFETCH_BASE, Packet, Setup};
use xbridge_model::{DRAM, Event, Model, Options};

fn model_on(bus: u8) -> Model {
    Model::with_options(Options { endpoint_bus: bus, ..Options::default() })
}

fn connect(model: &Model) -> Bridge {
    Bridge::with_transport(model.clone(), false)
}

fn setup(bus: u8) -> (Model, Device) {
    let model = model_on(bus);
    let mut device = Device::find(connect(&model)).unwrap();
    device.setup().unwrap();
    (model, device)
}

fn numbers(model: &Model) -> Vec<u16> {
    let dock = model.lock();
    let end = usize::from(dock.endpoint_bus());
    dock.config[..end].iter().map(|c| u16::from_le_bytes([c[0x19], c[0x1a]])).collect()
}

#[test]
fn config_and_bar_restore() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        assert_eq!(device.config_read(0, 4), Ok(0x0001_1234));
        assert_eq!(device.config_read(8, 1), Ok(1));
        let before = model.lock().config[usize::from(bus)].clone();
        let bars = device.bridge().pcie_bars(bus).unwrap();
        let dock = model.lock();
        assert_eq!(dock.config[usize::from(bus)], before);
        assert_eq!(bars.map(|b| b.size), dock.bars.each_ref().map(|b| b.len() as u64));
        assert!(dock.errors.is_empty());
    }
}

#[test]
fn assigned_addresses() {
    for bus in [4, 2] {
        let (_, mut device) = setup(bus);
        let bars = *device.bars();
        assert_eq!(bars.map(|b| b.address), [0x8_0000_0000, 0, 0x1000_0000, 0x1000_8000, 0, 0]);
        let regs = [0x10, 0x14, 0x18, 0x1c, 0x20].map(|reg| device.config_read(reg, 4).unwrap());
        assert_eq!(regs, [0xc, 0x8, 0x1000_0000, 0x1000_8008, 0x1]);
        assert_eq!(device.config_read(4, 2).unwrap() & 7, 2);
        device.bus_master(true).unwrap();
        assert_eq!(device.config_read(4, 2).unwrap() & 7, 6);
        device.bus_master(false).unwrap();
        assert_eq!(device.config_read(4, 2).unwrap() & 7, 2);
        let mapped = *device.map().unwrap();
        assert_eq!(mapped.map(|b| (b.address, b.size)), bars.map(|b| (b.address, b.size)));
    }
}

#[test]
fn bars_that_do_not_fit() {
    for bus in [4, 2] {
        let (_, mut device) = setup(bus);
        let mut bars = [Bar::default(); 6];
        for (flags, size) in [(0u32, 1u64 << 32), (4, 1 << 32), (8, 1 << 32), (12, 1 << 36)] {
            bars[0] = Bar { size, flags, ..Bar::default() };
            assert_eq!(device.bridge().pcie_assign(bus, &mut bars, MMIO_BASE, PREFETCH_BASE), Err(Error::OutOfRange));
            assert_eq!(device.config_read(4, 2).unwrap() & 7, 0);
        }
        bars[0].size = 1 << 35;
        device.bridge().pcie_assign(bus, &mut bars, MMIO_BASE, PREFETCH_BASE).unwrap();
    }
}

#[test]
fn single_tlp_byte_enables() {
    for bus in [4, 2] {
        let (_, mut device) = setup(bus);
        let address = device.bars()[3].address;
        device.bridge().write(address, b"abcd").unwrap();
        device.bridge().packet(Packet::MemoryWrite, address + 1, 0x1234, 2).unwrap();
        let mut got = [0; 4];
        device.bridge().read(address, &mut got).unwrap();
        assert_eq!(&got, b"a\x34\x12d");
        assert_eq!(device.bridge().packet(Packet::MemoryRead, address + 1, 0, 2), Ok(0x1234));
        assert_eq!(device.bridge().packet(Packet::MemoryRead, address + 3, 0, 2), Err(Error::InvalidArgument));
    }
}

#[test]
fn stream_both_directions_and_64bit_address() {
    let payload: Vec<u8> = (0u8..=255).cycle().take(256 * 4097).collect();
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        device.bridge().write(DRAM, &payload).unwrap();
        let mut got = vec![0; payload.len()];
        device.bridge().read(DRAM, &mut got).unwrap();
        assert_eq!(got, payload);
        assert!(model.lock().log.iter().any(|event| matches!(event, Event::Bulk { size: HALF, .. })));
    }
}

#[test]
fn failed_stream_is_not_left_armed() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        let address = device.bars()[3].address;
        model.lock().faults.short_bulk_next = true;
        assert_eq!(device.bridge().write(address, &[0; 4096]), Err(Error::Io));
        assert!(!model.lock().is_streaming());
        assert_eq!(device.bridge().sram_write(0, &[0; 512]), Err(Error::Stopped));
        assert_eq!(device.bridge().write(address, &[0; 4]), Err(Error::Stopped));
        let mut buf = [0; 4];
        assert_eq!(device.bridge().read(address, &mut buf), Err(Error::Stopped));
        device.bridge().write32(address, 5).unwrap();
        assert_eq!(device.bridge().read32(address), Ok(5));
        assert!(model.lock().errors.is_empty());
    }
}

#[test]
fn after_slot_power_only_streams() {
    for bus in [4, 2] {
        let (_, mut device) = setup(bus);
        device.bridge().reset_slot(true).unwrap();
        assert_eq!(device.bridge().sram_write(0, &[0; 512]), Err(Error::Stopped));
        device.bridge().pcie_find().unwrap();
        let address = device.setup().unwrap()[3].address;
        device.bridge().write(address, b"abcd").unwrap();
        let mut got = [0; 4];
        device.bridge().read(address, &mut got).unwrap();
        assert_eq!(&got, b"abcd");
    }
}

#[test]
fn usb2_and_usb3_xdata_limits_and_banks() {
    let payload: Vec<u8> = (0u8..=255).cycle().take(256 * 5).collect();
    for bus in [4, 2] {
        for (usb2, cap) in [(false, 512), (true, 64)] {
            let model = Model::with_options(Options { usb2, endpoint_bus: bus, ..Options::default() });
            let mut bridge = Bridge::with_transport(model.clone(), usb2);
            model.lock().xdata[1][0x100..0x600].copy_from_slice(&payload);
            let mut out = vec![0; payload.len()];
            bridge.xdata_read(1, 0x100, &mut out).unwrap();
            assert_eq!(out, payload);
            assert!(model.lock().log.iter().all(|event| matches!(*event, Event::Control { size, .. } if size <= cap)));
            bridge.xdata_write(1, 0x400, b"xyz").unwrap();
            let dock = model.lock();
            assert_eq!(&dock.xdata[1][0x400..0x403], b"xyz");
            for event in &dock.log {
                if let Event::Control { setup, size } = *event
                    && setup.request == 0xe5
                {
                    assert_eq!(size, 0);
                }
            }
        }
    }
}

#[test]
fn completion_status_timeout_short_transfer() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        model.lock().faults.completion_status = 1;
        assert_eq!(device.config_read(0, 4), Err(Error::Protocol));
        {
            let mut dock = model.lock();
            dock.faults.completion_status = 0;
            dock.faults.firmware_status = 255;
        }
        assert_eq!(device.config_read(0, 4), Err(Error::Timeout));
        {
            let mut dock = model.lock();
            dock.faults.firmware_status = 0;
            dock.faults.short_next = true;
        }
        let mut buf = [0; 4];
        assert_eq!(device.bridge().xdata_read(0, 0, &mut buf), Err(Error::Io));
        model.lock().faults.timeout_next = true;
        assert_eq!(device.bridge().xdata_read(0, 0, &mut buf), Err(Error::Timeout));
    }
}

#[test]
fn capabilities_and_cycle_detection() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        assert_eq!(device.bridge().pcie_capability(bus, 5), Ok(0x50));
        assert_eq!(device.bridge().pcie_extended_capability(bus, 11), Ok(0x100));
        model.lock().config[usize::from(bus)][0x51] = 0x50;
        assert_eq!(device.bridge().pcie_capability(bus, 9), Err(Error::Protocol));
    }
}

#[test]
fn reject_misalignment_and_overflow_before_io() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        let n = model.lock().log.len();
        let mut buf = [0; 4];
        assert_eq!(device.bridge().read(1, &mut buf), Err(Error::InvalidArgument));
        assert_eq!(device.bridge().write(0xffff_ffff_ffff_fffc, b"12345678"), Err(Error::InvalidArgument));
        assert_eq!(device.bridge().xdata_read(0, 65535, &mut buf), Err(Error::InvalidArgument));
        assert_eq!(model.lock().log.len(), n);
    }
}

#[test]
fn xdata_alias_write_and_boundary_crossing() {
    for bus in [4, 2] {
        let (model, mut device) = setup(bus);
        device.bridge().xdata_write(0, 0xa800, b"ABCD").unwrap();
        {
            let mut dock = model.lock();
            assert_eq!(&dock.sys[0x800..0x804], b"ABCD");
            *dock.sys.last_mut().unwrap() = 0x55;
            dock.xdata[0][0xb000] = 0xaa;
        }
        let mut result = [0; 2];
        device.bridge().xdata_read(0, 0xafff, &mut result).unwrap();
        assert_eq!(result, [0x55, 0xaa]);
    }
}

#[test]
fn new_dock_then_the_same_dock_again() {
    for bus in 1..=4 {
        let model = model_on(bus);
        let endpoint = model.lock().config[usize::from(bus)].clone();
        assert_eq!(connect(&model).pcie_find(), Ok(bus));
        let routed = model.lock().config.clone();
        let expected: Vec<u16> = (0..bus).map(|i| u16::from(bus) << 8 | u16::from(i + 1)).collect();
        assert_eq!(numbers(&model), expected);
        assert_eq!(routed[usize::from(bus)], endpoint);
        model.lock().config_writes.clear();
        assert_eq!(connect(&model).pcie_find(), Ok(bus));
        let dock = model.lock();
        assert_eq!(dock.config, routed);
        assert_eq!(dock.config_writes.len(), 6 * usize::from(bus));
        assert!(dock.errors.is_empty());
    }
}

#[test]
fn numbers_left_by_others() {
    let cases: [[u32; 2]; 4] =
        [[0x00ff_0100, 0x00ff_0201], [0x0001_0100, 0], [0x0002_0100, 0x0005_0500], [0x0004_0200, 0x0004_0200]];
    for left in cases {
        let model = model_on(2);
        {
            let mut dock = model.lock();
            for (config, value) in dock.config.iter_mut().zip(left) {
                config[0x18..0x1c].copy_from_slice(&value.to_le_bytes());
            }
        }
        assert_eq!(connect(&model).pcie_find(), Ok(2));
        assert_eq!(numbers(&model), [0x201, 0x202]);
        assert!(model.lock().errors.is_empty());
    }
}

#[test]
fn no_device() {
    for bus in [0, 1, 2] {
        let model = model_on(2);
        model.lock().faults.missing_bus = Some(bus);
        assert_eq!(connect(&model).pcie_find(), Err(Error::NoDevice));
        let dock = model.lock();
        if bus == 0 {
            assert!(dock.config_writes.is_empty());
        } else {
            assert!(dock.config_writes.iter().all(|&(_, reg)| reg != 0x20));
        }
    }
    for identity in [[0xff; 4], [0; 4]] {
        let model = model_on(2);
        model.lock().config[2][..4].copy_from_slice(&identity);
        assert_eq!(connect(&model).pcie_find(), Err(Error::NoDevice));
    }
}

#[test]
fn a_device_that_is_still_starting() {
    let model = model_on(2);
    model.lock().faults.starting = 5;
    let mut bridge = connect(&model);
    assert_eq!(bridge.pcie_find(), Ok(2));
    assert_eq!(model.lock().faults.starting, 0);
    model.lock().faults.starting = 1;
    assert_eq!(bridge.config_read(2u8, 0, 4), Err(Error::Retry));
    assert!(model.lock().errors.is_empty());
}

#[test]
fn too_many_bridges_and_errors() {
    let model = model_on(4);
    model.lock().config[4][0x0e] = 1;
    assert_eq!(connect(&model).pcie_find(), Err(Error::NoDevice));
    let model = model_on(2);
    model.lock().faults.firmware_status = 255;
    assert_eq!(connect(&model).pcie_find(), Err(Error::Timeout));
}

/// A program that is killed after the first packet of a read of 4 KiB from the start of DRAM.
fn killed_program(model: &Model) {
    let mut request = [0; 12];
    request[..8].copy_from_slice(&DRAM.to_le_bytes());
    request[8..].copy_from_slice(&1024u32.to_le_bytes());
    let setup = Setup { kind: 0x40, request: 0xf0, value: 0x0f20, index: 2 };
    model.lock().control_out(setup, &request).unwrap();
    model.lock().break_off();
}

fn numbered(usb2: bool) -> (Model, Vec<u8>) {
    let data: Vec<u8> = (0..65536u32).flat_map(|i| i.to_le_bytes()).collect();
    let model = Model::with_options(Options { usb2, ..Options::default() });
    model.lock().dram[..data.len()].copy_from_slice(&data);
    (model, data)
}

#[test]
fn a_read_that_nobody_finished_does_not_shift_the_next_one() {
    for usb2 in [false, true] {
        for clean in [false, true] {
            let (model, data) = numbered(usb2);
            killed_program(&model);
            let mut bridge = Bridge::with_transport(model.clone(), usb2);
            if clean {
                bridge.take_over().unwrap();
            }
            let mut out = [0; 4096];
            bridge.read(DRAM + 8192, &mut out).unwrap();
            assert_eq!(out == data[8192..12288], clean);
            assert!(model.lock().errors.is_empty());
        }
    }
}

#[test]
fn the_first_read_after_an_opening_ends_whatever_came_before() {
    for usb2 in [false, true] {
        for packets in [0, 1, 2, 16, 31, 32, 33] {
            let (model, data) = numbered(usb2);
            let mut out = vec![0; packets * 1024];
            let mut bridge = Bridge::with_transport(model.clone(), usb2);
            bridge.read(DRAM, &mut out[..]).unwrap();
            let mut bridge = Bridge::with_transport(model.clone(), usb2);
            bridge.take_over().unwrap();
            let mut out = [0; 1024];
            bridge.read(DRAM + 4096, &mut out).unwrap();
            assert_eq!(out, data[4096..5120]);
        }
    }
    // If only the dock counts from 0 again, the host waits for a packet with another number.
    let (model, _) = numbered(false);
    let mut bridge = connect(&model);
    bridge.read(DRAM, &mut [0; 1024]).unwrap();
    bridge.xdata_write(0, 0x9094, &[1]).unwrap();
    assert_eq!(bridge.read(DRAM, &mut [0; 1024]), Err(Error::Timeout));
}

#[test]
fn old_data_becomes_an_error() {
    let (model, _) = numbered(false);
    let mut bridge = connect(&model);
    bridge.check_reads(DRAM + 0x1_0000).unwrap();
    bridge.check_reads(DRAM + 0x1_0000).unwrap();
    bridge.read(DRAM, &mut [0; 4]).unwrap();
    // This session does not clear what the killed program has left.
    killed_program(&model);
    let mut bridge = connect(&model);
    assert_eq!(bridge.check_reads(DRAM + 0x1_0000), Err(Error::Protocol));
    assert_eq!(bridge.read(DRAM, &mut [0; 4]), Err(Error::Stopped));
}

#[test]
fn a_dock_with_an_active_transfer_is_left_alone() {
    let model = Model::new();
    let mut bridge = connect(&model);
    bridge.xdata_write(0, 0xc450, &[1]).unwrap();
    let n = model.lock().log.len();
    assert_eq!(bridge.take_over(), Err(Error::Io));
    assert_eq!(model.lock().log.len(), n + 1);
    assert_eq!(bridge.read(DRAM, &mut [0; 4]), Err(Error::Stopped));
}

#[test]
fn no_empty_or_broken_packets() {
    let (model, mut device) = setup(4);
    let n = model.lock().log.len();
    assert_eq!(device.bridge().write(DRAM, &[]), Ok(()));
    for size in [1, 3, 5] {
        assert_eq!(device.bridge().write(DRAM, &[0; 5][..size]), Err(Error::InvalidArgument));
    }
    assert_eq!(model.lock().log.len(), n);
}
