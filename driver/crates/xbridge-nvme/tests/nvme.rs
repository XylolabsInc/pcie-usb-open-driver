// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! The NVMe driver on the modeled controllers.
use xbridge::{Bridge, Device, Driver};
use xbridge_model::Model;
use xbridge_nvme::{Error, Nvme};

const BLOCK: usize = 512;

fn device(model: &Model) -> Device {
    Device::find(Bridge::with_transport(model.clone(), false)).unwrap()
}

/// 1 MiB in which every block is different.
fn content() -> Vec<u8> {
    (0..1u32 << 18).flat_map(|word| word.wrapping_mul(0x9e37_79b1).to_le_bytes()).collect()
}

/// The controller is off, cannot write any more, and the model saw no mistake.
fn assert_off(model: &Model) {
    let dock = model.lock();
    assert_eq!(dock.bars[0][0x1c], 0);
    assert_eq!(dock.config[2][4] & 6, 2);
    assert_eq!(dock.errors, [""; 0]);
}

#[test]
fn identify_twice() {
    let model = Model::nvme();
    let mut device = device(&model);
    for _ in 0..2 {
        let nvme = Nvme::attach(&mut device).unwrap();
        let identity = nvme.identity().clone();
        nvme.stop().unwrap();
        assert_eq!((&*identity.model, &*identity.serial), ("Modeled NVMe controller", "MODEL-0001"));
        assert_eq!((&*identity.firmware, identity.capacity, identity.namespaces), ("1.0", 1_000_000_000_000, 1));
        assert_off(&model);
    }
}

#[test]
fn a_failed_start_turns_the_controller_off() {
    let model = Model::nvme();
    model.lock().faults.nvme_status = 0x0b;
    assert_eq!(Nvme::attach(&mut device(&model)).unwrap_err(), Error::Status(0x0b));
    assert_off(&model);
}

#[test]
fn other_devices_are_left_alone() {
    let model = Model::new();
    let mut device = device(&model);
    let before = model.lock().config_writes.len();
    assert_eq!(Nvme::attach(&mut device).unwrap_err(), Error::Bridge(xbridge::Error::NoDevice));
    assert_eq!(model.lock().config_writes.len(), before);
}

#[test]
fn reads_of_all_sizes() {
    let content = content();
    let model = Model::nvme_disk(content.clone());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    assert_eq!((disk.namespace().blocks, disk.block_size()), (2048, BLOCK));
    for (first, count) in [
        (0, 1),
        (3, 2),
        (7, 3),
        (1, 8),
        (5, 9),
        (0, 16),
        (9, 33),
        (2047, 1),
        (100, 511),
        (0, 512),
        (3, 513),
        (1, 1027),
        (0, 2048),
    ] {
        let mut data = vec![0; count * BLOCK];
        disk.read(first, &mut data).unwrap();
        let start = first as usize * BLOCK;
        assert!(data == content[start..start + data.len()], "{count} blocks from {first}");
    }
    disk.read(5, &mut []).unwrap();
    // The queues stay for the next one.
    nvme.disk(1).unwrap().read(0, &mut [0; BLOCK]).unwrap();
    nvme.stop().unwrap();
    assert_off(&model);
    assert!(*model.lock().disk().unwrap() == content);
}

#[test]
fn writes_only_after_permission() {
    let mut content = content();
    let model = Model::nvme_disk(content.clone());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    assert_eq!(disk.write(0, &[1; BLOCK]), Err(Error::ReadOnly));
    assert!(*model.lock().disk().unwrap() == content);
    disk.allow_writes();
    for (first, count) in [(0, 1), (3, 9), (1, 128), (17, 129), (900, 1100), (2047, 1)] {
        let data: Vec<u8> = (0..count * BLOCK).map(|i| (i / 7 + first) as u8).collect();
        disk.write(first as u64, &data).unwrap();
        content[first * BLOCK..][..data.len()].copy_from_slice(&data);
        assert!(*model.lock().disk().unwrap() == content, "{count} blocks from {first}");
        // The next read has to find its place in the completion queue again.
        let mut back = vec![0; data.len()];
        disk.read(first as u64, &mut back).unwrap();
        assert!(back == data);
    }
    disk.flush().unwrap();
    nvme.stop().unwrap();
    assert_off(&model);
}

#[test]
fn ranges_outside_the_disk() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    let requests = model.lock().log.len();
    for (first, size) in [(2048, BLOCK), (2047, 2 * BLOCK), (u64::MAX, BLOCK), (0, 100)] {
        assert_eq!(disk.read(first, &mut vec![0; size]), Err(Error::InvalidRange));
        assert_eq!(disk.write(first, &vec![0; size]), Err(Error::InvalidRange));
    }
    assert_eq!(model.lock().log.len(), requests);
    assert_eq!(nvme.disk(2).unwrap_err(), Error::Status(0x0b));
}

#[test]
fn a_failed_command_and_the_next_one() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    model.lock().faults.nvme_status = 0x281;
    assert_eq!(disk.write(0, &[1; BLOCK]), Err(Error::Status(0x281)));
    model.lock().faults.nvme_status = 0;
    disk.write(0, &[1; BLOCK]).unwrap();
    disk.read(0, &mut [0; BLOCK]).unwrap();
}

#[test]
fn commands_behind_a_failed_one_never_run() {
    let mut content = content();
    let model = Model::nvme_disk(content.clone());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    let mut data = vec![0; 512 * BLOCK];
    for write in [true, false] {
        // Four commands, of which the first fails.
        model.lock().faults.nvme_status = 0x281;
        let result = if write { disk.write(0, &data) } else { disk.read(0, &mut data) };
        assert_eq!(result, Err(Error::Status(0x281)));
        model.lock().faults.nvme_status = 0;
        disk.write(1000, &[7; BLOCK]).unwrap();
        content[1000 * BLOCK..][..BLOCK].fill(7);
        assert!(*model.lock().disk().unwrap() == content);
        disk.read(1500, &mut data).unwrap();
        assert!(data == content[1500 * BLOCK..][..data.len()]);
    }
}

#[test]
fn nothing_touches_the_data_of_a_command_without_an_answer() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    model.lock().faults.nvme_silent = true;
    assert_eq!(disk.write(0, &[1; BLOCK]), Err(Error::Timeout("no completion")));
    let before = model.lock().sram.clone();
    assert_eq!(disk.write(0, &[2; BLOCK]), Err(Error::Stopped));
    assert_eq!(disk.read(0, &mut [0; BLOCK]), Err(Error::Stopped));
    assert_eq!(disk.flush(), Err(Error::Stopped));
    assert!(model.lock().sram == before);
}

#[test]
fn a_controller_with_short_queues_has_no_disk() {
    let mut device = device(&Model::nvme());
    let mut nvme = Nvme::attach(&mut device).unwrap();
    assert!(matches!(nvme.disk(1), Err(Error::Unsupported(_))));
}

#[test]
fn a_failed_bulk_read_stops_the_session() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    model.lock().faults.short_in_next = true;
    assert_eq!(disk.read(0, &mut [0; BLOCK]), Err(Error::Bridge(xbridge::Error::Io)));
    assert_eq!(disk.read(0, &mut [0; BLOCK]), Err(Error::Stopped));
    nvme.stop().unwrap();
    assert_off(&model);
}

#[test]
fn a_controller_that_stays_on_keeps_its_buffer() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    model.lock().faults.nvme_silent = true;
    assert_eq!(disk.write(0, &[1; BLOCK]), Err(Error::Timeout("no completion")));
    model.lock().faults.nvme_stuck = true;
    assert!(nvme.stop().is_err());
    let before = model.lock().sram.clone();
    assert_eq!(device.bridge().sram_write(xbridge::HALF, &[2; BLOCK]), Err(xbridge::Error::Stopped));
    assert!(model.lock().sram == before);
}

#[test]
fn an_empty_completion_is_not_a_success() {
    let model = Model::nvme_disk(content());
    let mut device = device(&model);
    let mut nvme = Nvme::attach(&mut device).unwrap();
    let mut disk = nvme.disk(1).unwrap();
    disk.allow_writes();
    disk.write(0, &[1; BLOCK]).unwrap();
    disk.write(0, &[1; BLOCK]).unwrap();
    // The third command waits for a phase bit of 0.
    model.lock().cq[..16].fill(0);
    model.lock().faults.nvme_silent = true;
    assert_eq!(disk.write(0, &[1; BLOCK]), Err(Error::WrongCompletion));
    assert_eq!(disk.write(0, &[2; BLOCK]), Err(Error::Stopped));
}

#[test]
fn the_queues_can_be_made_after_a_refusal() {
    for opcode in [9, 5, 1] {
        let model = Model::nvme_disk(content());
        let mut device = device(&model);
        let mut nvme = Nvme::attach(&mut device).unwrap();
        model.lock().faults.nvme_refuse = Some(opcode);
        assert!(matches!(nvme.disk(1), Err(Error::Status(_))));
        model.lock().faults.nvme_refuse = None;
        nvme.disk(1).unwrap().read(0, &mut [0; BLOCK]).unwrap();
        nvme.stop().unwrap();
        assert_off(&model);
    }
}
