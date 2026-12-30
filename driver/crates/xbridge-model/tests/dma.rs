// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! DesignWare eDMA copies, bulk buffer transfers, and fence waits against the software model.
use std::time::{Duration, Instant};
use xbridge::{
    Bridge, CQ_BASE, Device, DmaConfig, Error, HALF, SECTOR, SRAM_BASE, SRAM_SIZE, SYS_BASE, SYS_XDATA, Setup, Trigger,
};
use xbridge_model::{DRAM, Event, LISTS, Model, Options};

const BUSES: [u8; 2] = [4, 2];
const PAYLOAD: usize = HALF - SECTOR;

fn configure(device: &mut Device, trigger: Trigger, channel: u32) -> DmaConfig {
    let bars = *device.bars();
    let config = DmaConfig {
        registers: bars[2].address,
        register_bytes: bars[2].size,
        lists_bar: bars[0].address,
        lists_device: LISTS,
        lists_bytes: bars[0].size,
        scratch_device: LISTS + 0x3f_f000,
        trigger,
        channel,
    };
    device.bus_master(true).unwrap();
    device.bridge().dma_configure(&config).unwrap();
    config
}

fn setup_with(options: Options, trigger: Trigger, channel: u32) -> (Model, Device, DmaConfig) {
    let usb2 = options.usb2;
    let model = Model::with_options(options);
    let mut device = Device::find(Bridge::with_transport(model.clone(), usb2)).unwrap();
    device.setup().unwrap();
    let config = configure(&mut device, trigger, channel);
    (model, device, config)
}

fn setup(bus: u8) -> (Model, Device, DmaConfig) {
    setup_with(Options { endpoint_bus: bus, ..Options::default() }, Trigger::Dword, 0)
}

fn pattern(size: usize) -> Vec<u8> {
    (0..=u8::MAX).cycle().take(size).collect()
}

fn is_f2(event: &Event) -> bool {
    matches!(event, Event::Control { setup, .. } if setup.request == 0xf2)
}

#[test]
fn loopback_boundaries_preserve_device_and_host_guards() {
    let sizes =
        [1, 3, 511, 512, 513, 16_383, 16_384, 16_385, PAYLOAD - 1, PAYLOAD, PAYLOAD + 1, HALF, HALF + 1, 1_048_579];
    let guard = [b'H'; 16];
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        for n in sizes {
            let source = pattern(n);
            let destination = DRAM + 37;
            model.lock().dram[..n + 128].fill(b'G');
            device.bridge().dma_write(destination, &source).unwrap();
            {
                let dock = model.lock();
                assert_eq!(&dock.dram[37..37 + n], source.as_slice(), "bus {bus}, n {n}");
                assert_eq!(dock.dram[36], b'G', "bus {bus}, n {n}");
                assert_eq!(dock.dram[37 + n], b'G', "bus {bus}, n {n}");
            }
            let mut guarded = vec![b'H'; n + 32];
            device.bridge().dma_read(destination, &mut guarded[16..16 + n]).unwrap();
            assert_eq!(&guarded[..16], guard.as_slice(), "bus {bus}, n {n}");
            assert_eq!(&guarded[16..16 + n], source.as_slice(), "bus {bus}, n {n}");
            assert_eq!(&guarded[16 + n..], guard.as_slice(), "bus {bus}, n {n}");
        }
        assert!(model.lock().errors.is_empty());
    }
}

#[test]
fn loopback_of_4_mib() {
    let size = 4 << 20;
    let source = pattern(size);
    for bus in BUSES {
        let options = Options { dram_size: size + 4096, endpoint_bus: bus, ..Options::default() };
        let (model, mut device, _) = setup_with(options, Trigger::Dword, 0);
        device.bridge().dma_write(DRAM, &source).unwrap();
        let mut data = vec![0; size];
        device.bridge().dma_read(DRAM, &mut data).unwrap();
        assert_eq!(data, source);
        assert!(model.lock().errors.is_empty());
    }
}

#[test]
fn double_buffer_fill_overlaps_active_read() {
    let data = vec![0; 0x9_0000];
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        let start = model.lock().log.len();
        device.bridge().dma_write(DRAM, &data).unwrap();
        let dock = model.lock();
        let rows = &dock.log[start..];
        let begin = rows.iter().position(|e| matches!(e, Event::DmaStart { .. })).unwrap();
        let done = rows.iter().position(|e| matches!(e, Event::DmaDone { .. })).unwrap();
        let fill = begin + 1 + rows[begin + 1..].iter().position(is_f2).unwrap();
        assert!(begin < fill);
        assert!(fill < done);
        let starts: Vec<u8> = rows
            .iter()
            .filter_map(|e| match e {
                Event::Control { setup, .. } if setup.request == 0xf2 => Some(setup.index as u8),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [0, 16, 0]);
    }
}

#[test]
fn d2h_arm_submit_payload_trigger_order() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        let mut data = [0; 1024];
        let start = model.lock().log.len();
        device.bridge().dma_read(DRAM, &mut data).unwrap();
        let dock = model.lock();
        let rows = &dock.log[start..];
        let arm = rows.iter().position(is_f2).unwrap();
        let submit = rows.iter().position(|e| matches!(e, Event::Submit { .. })).unwrap();
        let dma_start = rows.iter().position(|e| matches!(e, Event::DmaStart { .. })).unwrap();
        let trigger = rows.iter().position(|e| matches!(e, Event::Trigger(_))).unwrap();
        assert!(arm < submit);
        assert!(submit < dma_start);
        assert!(dma_start < trigger);
        assert_eq!(dock.pending(), 0);
    }
}

#[test]
fn switchable_trigger_rules_and_channels() {
    for bus in BUSES {
        for trigger in [Trigger::Dword, Trigger::NvmePhase] {
            for channel in 0..4u32 {
                let options =
                    Options { usb2: !channel.is_multiple_of(2), trigger, endpoint_bus: bus, ..Options::default() };
                let (model, mut device, _) = setup_with(options, trigger, channel);
                let mut data = [b'Q'; 513];
                device.bridge().dma_write(DRAM, &data).unwrap();
                data.fill(0);
                device.bridge().dma_read(DRAM, &mut data).unwrap();
                assert_eq!(data, [b'Q'; 513]);
                assert!(model.lock().errors.is_empty());
            }
        }
    }
}

#[test]
fn wrong_trigger_fails_instead_of_succeeding() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        model.lock().set_trigger(Trigger::NvmePhase);
        let mut data = [0; 512];
        assert_eq!(device.bridge().dma_read(DRAM, &mut data), Err(Error::Timeout));
        assert!(model.lock().errors.iter().any(|e| e == "trigger does not match selected rule"));
        assert_eq!(device.bridge().dma_write(DRAM, &data), Err(Error::Stopped));
    }
}

#[test]
fn fence_value_and_timeout() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        model.lock().device_write(SYS_BASE + 0x800, &0x1234_5678u32.to_le_bytes()).unwrap();
        device.bridge().fence_wait(0x1234_5678, Duration::from_millis(10)).unwrap();
        assert_eq!(device.bridge().fence_wait(0x78, Duration::from_millis(3)), Err(Error::Timeout));
        assert!(model.lock().log.iter().any(|e| matches!(
            e,
            Event::Control { setup, .. } if setup.request == 0xe4 && setup.value == SYS_XDATA + 0x800
        )));
    }
}

#[test]
fn signal_collision_and_trigger_before_payload_rejected() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        let read = device.bridge().sram_read_start(0, 512).unwrap();
        {
            let mut dock = model.lock();
            let err = dock.device_write(SYS_BASE + 0x800, &[0; 4]).unwrap_err();
            assert!(err.contains("collides"), "{err}");
            let err = dock.device_write(CQ_BASE + 12, &[0; 4]).unwrap_err();
            assert!(err.contains("before payload"), "{err}");
        }
        device.bridge().sram_read_cancel(read);
    }
}

#[test]
fn dma_timeout_poison_and_stopped_residual() {
    for bus in BUSES {
        for stopped in [false, true] {
            let (model, mut device, _) = setup(bus);
            device.bridge().set_timeout(Duration::from_millis(4)).unwrap();
            {
                let mut dock = model.lock();
                dock.faults.stall_dma = !stopped;
                dock.faults.stopped_with_residual = stopped;
            }
            let start = Instant::now();
            assert_eq!(device.bridge().dma_write(DRAM, &[0; 1024]), Err(Error::Timeout));
            assert!(start.elapsed() < Duration::from_millis(200));
            assert_eq!(device.bridge().dma_write(DRAM, &[0; 4]), Err(Error::Stopped));
            assert!(model.lock().log.iter().any(|e| matches!(e, Event::DmaStop { .. })));
        }
    }
}

#[test]
fn abort_link_down_and_cancel_after_submit() {
    for bus in BUSES {
        for (abort, expected) in [(true, Error::Io), (false, Error::NoDevice)] {
            let (model, mut device, _) = setup(bus);
            {
                let mut dock = model.lock();
                dock.faults.abort_dma = abort;
                dock.faults.link_down = !abort;
            }
            assert_eq!(device.bridge().dma_write(DRAM, &[0; 4]), Err(expected));
        }
        let (model, mut device, _) = setup(bus);
        model.lock().faults.fail_doorbell = true;
        let mut data = [0; 512];
        assert_eq!(device.bridge().dma_read(DRAM, &mut data), Err(Error::Io));
        let dock = model.lock();
        assert_eq!(dock.pending(), 0);
        assert!(dock.log.contains(&Event::Cancel));
    }
}

#[test]
fn no_bulk_read_through_the_second_half() {
    let (model, mut device, _) = setup(4);
    let n = model.lock().log.len();
    for (offset, size) in [(HALF, 512), (HALF - SECTOR * 32, SECTOR * 33), (SRAM_SIZE - 0x4000, 512)] {
        assert_eq!(device.bridge().sram_read_start(offset, size).unwrap_err(), Error::InvalidArgument);
    }
    assert_eq!(model.lock().log.len(), n);
    // The dock itself takes such a read, but the word of the device doesn't end it.
    let mut dock = model.lock();
    let setup = Setup { kind: 0x40, request: 0xf2, value: 0x8001, index: 0x0110 };
    dock.control_out(setup, &[]).unwrap();
    dock.device_write(SRAM_BASE + HALF as u64, &[1; 512]).unwrap();
    dock.device_write(CQ_BASE + 12, &[0; 4]).unwrap();
    assert_eq!(dock.bulk_in(0x81, &mut [0; 512]), Err(Error::Timeout));
}

#[test]
fn a_dock_with_a_bulk_read_from_a_killed_program_is_refused() {
    let (model, mut device, _) = setup(4);
    let _read = device.bridge().sram_read_start(0, 512).unwrap();
    // The program is gone, and the system has taken its transfer back.
    let mut next = Bridge::with_transport(model.clone(), false);
    assert_eq!(next.take_over(), Err(Error::Io));
    assert_eq!(next.sram_write(0, &[0; 512]), Err(Error::Stopped));
    assert!(model.lock().errors.is_empty());
}

#[test]
fn bulk_read_and_after_a_failure() {
    let payload = pattern(512);
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        for offset in [1, SRAM_SIZE] {
            assert_eq!(device.bridge().sram_read_start(offset, 512).unwrap_err(), Error::InvalidArgument);
        }
        let read = device.bridge().sram_read_start(0, 512).unwrap();
        {
            let mut dock = model.lock();
            dock.device_write(SRAM_BASE, &payload).unwrap();
            dock.device_write(CQ_BASE + 12, &[0; 4]).unwrap();
        }
        let mut out = [0; 512];
        device.bridge().sram_read_finish(read, &mut out).unwrap();
        assert_eq!(out.as_slice(), payload.as_slice());
        device.bridge().set_timeout(Duration::from_millis(5)).unwrap();
        let read = device.bridge().sram_read_start(0, 512).unwrap();
        assert_eq!(device.bridge().sram_read_finish(read, &mut out), Err(Error::Timeout));
        assert_eq!(model.lock().pending(), 0);
        assert_eq!(device.bridge().sram_read_start(0, 512).unwrap_err(), Error::Stopped);
        assert_eq!(device.bridge().sram_write(0, &out), Err(Error::Stopped));
        assert_eq!(device.bridge().dma_write(DRAM, &out), Err(Error::Stopped));
        device.read32(0, 0).unwrap();
    }
}

#[test]
fn failed_write_ends_the_bulk_transfers() {
    let data = [0; 512];
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        model.lock().faults.short_bulk_next = true;
        assert_eq!(device.bridge().sram_write(0, &data), Err(Error::Io));
        assert_eq!(device.bridge().sram_write(0, &data), Err(Error::Stopped));
    }
}

#[test]
fn no_bus_mastering_no_copy() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        device.bus_master(false).unwrap();
        assert_eq!(device.bridge().dma_write(DRAM, &[0; 512]), Err(Error::Io));
        assert_eq!(model.lock().errors, ["bus mastering is off"]);
    }
}

#[test]
fn list_window() {
    for bus in BUSES {
        let (_model, mut device, config) = setup(bus);
        let ok = DmaConfig { lists_bytes: 0x1000, scratch_device: LISTS + 0xe00, ..config };
        device.bridge().dma_configure(&ok).unwrap();
        let bad = [
            DmaConfig { lists_bytes: 512, ..config },
            DmaConfig { lists_bytes: 0x1000, scratch_device: LISTS + 0xe10, ..config },
            DmaConfig { scratch_device: LISTS + 64, ..config },
        ];
        for invalid in bad {
            assert_eq!(device.bridge().dma_configure(&invalid), Err(Error::InvalidArgument));
        }
    }
}

#[test]
fn invalid_ranges() {
    for bus in BUSES {
        let (model, mut device, config) = setup(bus);
        let before = model.lock().log.len();
        assert_eq!(device.bridge().dma_write(config.scratch_device, &[0; 512]), Err(Error::InvalidArgument));
        assert_eq!(device.bridge().sram_write(1, &[b'a'; 512]), Err(Error::InvalidArgument));
        assert_eq!(device.bridge().sram_write(0, &[b'a'; 513]), Err(Error::InvalidArgument));
        assert_eq!(model.lock().log.len(), before);
    }
}

#[test]
fn short_bulk_never_publishes_output_or_starts_input_dma() {
    for bus in BUSES {
        let (model, mut device, _) = setup(bus);
        model.lock().faults.short_in_next = true;
        let mut data = [b'G'; 513];
        assert_eq!(device.bridge().dma_read(DRAM, &mut data), Err(Error::Io));
        assert_eq!(data, [b'G'; 513]);
        let (model, mut device, _) = setup(bus);
        model.lock().faults.short_bulk_next = true;
        let before = model.lock().log.len();
        assert_eq!(device.bridge().dma_write(DRAM, &data), Err(Error::Io));
        assert!(!model.lock().log[before..].iter().any(|e| matches!(e, Event::DmaStart { .. })));
    }
}

#[test]
fn nothing_else_while_a_bulk_read_waits() {
    let payload = pattern(512);
    let (model, mut device, _) = setup(4);
    let (_, mut other, _) = setup(4);
    let read = device.bridge().sram_read_start(0, 512).unwrap();
    let foreign = other.bridge().sram_read_start(0, 512).unwrap();
    let n = model.lock().log.len();
    let mut out = [0; 512];
    let bridge = device.bridge();
    assert_eq!(bridge.sram_read_start(HALF, 512).unwrap_err(), Error::Busy);
    assert_eq!(bridge.sram_write(HALF, &payload), Err(Error::Busy));
    assert_eq!(bridge.read(DRAM, &mut out), Err(Error::Busy));
    assert_eq!(bridge.dma_read(DRAM, &mut out), Err(Error::Busy));
    assert_eq!(bridge.dma_write(DRAM, &payload), Err(Error::Busy));
    assert_eq!(bridge.take_over(), Err(Error::Busy));
    assert_eq!(bridge.sram_read_finish(foreign, &mut out), Err(Error::InvalidArgument));
    assert_eq!(model.lock().log.len(), n);
    {
        let mut dock = model.lock();
        dock.device_write(SRAM_BASE, &payload).unwrap();
        dock.device_write(CQ_BASE + 12, &[0; 4]).unwrap();
    }
    bridge.sram_read_finish(read, &mut out).unwrap();
    assert_eq!(out.as_slice(), payload.as_slice());
    bridge.sram_write(HALF, &payload).unwrap();
}

#[test]
fn a_short_read_into_a_short_buffer_is_an_error() {
    let (model, mut device, _) = setup(4);
    let read = device.bridge().sram_read_start(0, 512).unwrap();
    model.lock().faults.short_in_next = true;
    assert_eq!(device.bridge().sram_read_finish(read, &mut [0; 511]), Err(Error::Io));
    assert_eq!(model.lock().pending(), 0);
    assert_eq!(device.bridge().sram_write(0, &[0; 512]), Err(Error::Stopped));
}
