// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! A device of the test's own in the modeled dock.
use xbridge::{Bridge, Device as PciDevice, Error, SRAM_BASE};
use xbridge_model::{Card, CardInfo, Dock, Model, Options};

#[derive(Debug, Default)]
struct Register {
    word: u32,
    reads: usize,
}

impl Card for Register {
    fn read(&mut self, _: &mut Dock, _: usize, _: usize, _: usize) -> Result<Vec<u8>, String> {
        self.reads += 1;
        Ok(self.word.to_le_bytes().to_vec())
    }

    fn write(&mut self, _: &mut Dock, _: usize, _: usize, data: &[u8]) -> Result<(), String> {
        self.word = u32::from_le_bytes(data.try_into().map_err(|_| "word required")?);
        Ok(())
    }

    fn config_write(&mut self, register: usize, value: u32, enables: u8) -> Result<(), String> {
        if register == 0x40 && value & 0x10000 != 0 && enables & 4 != 0 {
            return Err("MSI forbidden".into());
        }
        Ok(())
    }
}

#[test]
fn registers_and_bus_master() {
    let info = CardInfo {
        identity: 0x5678_1234,
        class: 0x12_0000,
        revision: 2,
        subsystem: 0,
        bar_sizes: [0x1000, 0, 0x400_0000, 0, 0x800_0000, 0],
        bar_flags: [12, 0, 12, 0, 12, 0],
        capabilities: vec![(0x60, 0x10), (0x40, 5)],
    };
    let model = Model::with_device(Options { endpoint_bus: 2, ..Options::default() }, info, Register::default());
    assert_eq!(model.lock().card_read(SRAM_BASE, 4), Err("bus mastering is off".into()));
    let mut device = PciDevice::find(Bridge::with_transport(model.clone(), false)).unwrap();
    let bars = *device.setup().unwrap();
    assert_eq!(bars[2].size, 0x400_0000);
    assert_eq!(bars[4].size, 0x800_0000);
    device.write32(0, 0, 42).unwrap();
    assert_eq!(device.read32(0, 0), Ok(42));
    assert_eq!(model.lock().card::<Register>().unwrap().reads, 1);
    assert_eq!(device.config_write(0x42, 1, 2), Err(Error::Protocol));
    device.bus_master(true).unwrap();
    assert_eq!(model.lock().card_read(SRAM_BASE, 4), Ok(vec![0; 4]));
    assert!(model.lock().card_read(0x1000, 4).is_err());
}

#[derive(Debug)]
struct FailingWait;
impl Card for FailingWait {
    fn read(&mut self, _: &mut Dock, _: usize, _: usize, _: usize) -> Result<Vec<u8>, String> {
        Ok(vec![0; 4])
    }
    fn write(&mut self, _: &mut Dock, _: usize, _: usize, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn wait(&mut self, dock: &mut Dock) -> Result<(), String> {
        assert_eq!(dock.armed(), Some((true, 0, 512)));
        Err("wait failed".into())
    }
}

#[test]
fn wait_failure_is_the_transfer_result() {
    use std::time::Duration;
    use xbridge::{Setup, Transport};
    let info = CardInfo {
        identity: 1,
        class: 0,
        revision: 0,
        subsystem: 0,
        bar_sizes: [0; 6],
        bar_flags: [0; 6],
        capabilities: vec![],
    };
    let mut model = Model::with_device(Options::default(), info, FailingWait);
    let timeout = Duration::from_secs(1);
    model.control_out(Setup { kind: 0x40, request: 0xf2, value: 0x8001, index: 0 }, &[], timeout).unwrap();
    let ticket = model.submit_in(0x81, 512, timeout).unwrap();
    assert_eq!(model.finish_in(ticket, &mut [0; 512], timeout), Err(Error::Protocol));
    assert_eq!(model.lock().errors.last().unwrap(), "wait failed");
}
