// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! A device of the test's own in the modeled dock.
use xbridge::{Bar, Bridge, Device as PciDevice, Error, MMIO_BASE, PREFETCH_BASE, SRAM_BASE, SYS_BASE};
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

#[test]
fn device_address_rejects_bar_base_wrap() {
    let model = Model::new();
    let mut device = PciDevice::find(Bridge::with_transport(model.clone(), false)).unwrap();
    {
        let mut dock = model.lock();
        let cfg = &mut dock.config[4];
        cfg[4] |= 2;
        cfg[0x10..0x14].copy_from_slice(&0xffff_fffcu32.to_le_bytes());
        cfg[0x14..0x18].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    }
    device.map().unwrap();
    assert_eq!(device.address(0, 0, 0), Ok(0xffff_ffff_ffff_fff0));
    assert_eq!(device.address(0, 0xc, 4), Ok(0xffff_ffff_ffff_fffc));
    assert_eq!(device.address(0, 0xc, 8), Err(Error::InvalidArgument));
    assert_eq!(device.address(0, 0x10, 4), Err(Error::InvalidArgument));
    assert_eq!(device.address(0, 0x10, 0), Err(Error::InvalidArgument));
    assert_eq!(device.address(0, 0, 0x40_0004), Err(Error::InvalidArgument));
    assert_eq!(device.address(0, u64::MAX, 4), Err(Error::InvalidArgument));
    assert!(model.lock().errors.is_empty());
}

#[test]
fn pcie_assign_rejects_wide_bar5_small_size_and_high_flags() {
    let model = Model::new();
    let mut bridge = Bridge::with_transport(model.clone(), false);
    let bus = bridge.pcie_find().unwrap();
    let mut zero = [Bar::default(); 6];
    assert!(bridge.pcie_assign(bus, &mut zero, MMIO_BASE, PREFETCH_BASE).is_ok());
    let mut wide5 = [Bar::default(); 6];
    wide5[5] = Bar { index: 5, address: 0, size: 4096, flags: 4 };
    assert_eq!(bridge.pcie_assign(bus, &mut wide5, MMIO_BASE, PREFETCH_BASE), Err(Error::InvalidArgument));
    assert!(!model.lock().config_writes.contains(&(bus, 0x28)));
    let mut small = [Bar::default(); 6];
    small[0] = Bar { index: 0, address: 0, size: 4, flags: 0 };
    assert_eq!(bridge.pcie_assign(bus, &mut small, MMIO_BASE, PREFETCH_BASE), Err(Error::OutOfRange));
    let mut flags = [Bar::default(); 6];
    flags[0] = Bar { index: 0, address: 0, size: 4096, flags: 0x100 };
    assert_eq!(bridge.pcie_assign(bus, &mut flags, MMIO_BASE, PREFETCH_BASE), Err(Error::InvalidArgument));
    let mut big = [Bar::default(); 6];
    big[0] = Bar { index: 0, address: 0, size: 1 << 63, flags: 12 };
    assert_eq!(bridge.pcie_assign(bus, &mut big, MMIO_BASE, u64::MAX), Err(Error::OutOfRange));
    assert!(model.lock().errors.is_empty());
}

#[test]
fn model_stream_and_nvme_ring_bounds() {
    use std::time::Duration;
    use xbridge::{Setup, Transport};

    let mut model = Model::new();
    let timeout = Duration::from_secs(1);
    let arm = |words: u32| {
        let mut payload = [0; 12];
        payload[..8].copy_from_slice(&SRAM_BASE.to_le_bytes());
        payload[8..].copy_from_slice(&words.to_le_bytes());
        payload
    };
    let setup = Setup { kind: 0x40, request: 0xf0, value: 0x0f20, index: 2 };
    assert_eq!(model.control_out(setup, &arm(0), timeout), Ok(12));
    assert!(!model.lock().is_streaming());
    let large = model.control_out(setup, &arm(0x4000_0000), timeout);
    #[cfg(target_pointer_width = "32")]
    {
        assert_eq!(large, Err(Error::Protocol));
        assert!(!model.lock().is_streaming());
    }
    #[cfg(not(target_pointer_width = "32"))]
    {
        assert_eq!(large, Ok(12));
        assert!(model.lock().is_streaming());
    }
    assert_eq!(model.control_out(setup, &arm(0), timeout), Ok(12));
    assert!(!model.lock().is_streaming());

    let nvme = Model::nvme();
    let mut device = PciDevice::find(Bridge::with_transport(nvme.clone(), false)).unwrap();
    device.setup().unwrap();
    device.bus_master(true).unwrap();
    {
        let mut dock = nvme.lock();
        for i in 0..64 {
            let entry = &mut dock.sram[64 * i..64 * (i + 1)];
            entry[0] = 6;
            entry[24..32].copy_from_slice(&(SRAM_BASE + 0x4000).to_le_bytes());
            entry[40] = 1;
        }
    }
    device.write32(0, 0x24, 64 << 16 | 64).unwrap();
    device.write32(0, 0x28, SRAM_BASE as u32).unwrap();
    device.write32(0, 0x2c, (SRAM_BASE >> 32) as u32).unwrap();
    device.write32(0, 0x30, SYS_BASE as u32).unwrap();
    device.write32(0, 0x34, (SYS_BASE >> 32) as u32).unwrap();
    device.write32(0, 0x14, 4 << 20 | 6 << 16 | 1).unwrap();
    for tail in 1..=64u32 {
        device.write32(0, 0x1000, tail).unwrap();
    }
    device.write32(0, 0x28, 0xffff_f000).unwrap();
    device.write32(0, 0x2c, 0xffff_ffff).unwrap();
    assert_eq!(device.write32(0, 0x1000, 0), Err(Error::Protocol));
    assert_eq!(nvme.lock().errors.last().unwrap(), "submission queue overflow");
}
