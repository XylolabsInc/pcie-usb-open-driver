// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Show what is on the PCIe bus: every bridge on the way and the device, its link, capabilities, BARs and config space.
use std::process::ExitCode;
use xbctl_cli::{Args, Exit, hexdump, usage};
use xbridge::{Bridge, Device, Result};
use xbridge_model::Model;

const USAGE: &str = "config_space (-d BUS:ADDRESS | --emulator)\n
Show what is on the PCIe bus: every bridge on the way and the device, its link, capabilities, BARs and config space.";

/// ID and offset of every capability in the first 256 bytes.
fn capabilities(bridge: &mut Bridge, bus: u8) -> Result<Vec<(u32, u32)>> {
    let mut found = Vec::new();
    if bridge.config_read(bus, 6, 2)? & 0x10 == 0 {
        return Ok(found);
    }
    let mut at = bridge.config_read(bus, 0x34, 1)? & 0xfc;
    while at != 0 && !found.iter().any(|&(_, seen)| seen == at) {
        let head = bridge.config_read(bus, at, 4)?;
        found.push((head & 0xff, at));
        at = head >> 8 & 0xfc;
    }
    Ok(found)
}

fn run() -> std::result::Result<(), Exit> {
    let args = Args::parse()?;
    if !args.rest.is_empty() {
        return Err(usage("too many arguments"));
    }
    let mut device = Device::find(args.connect(Model::new)?)?;
    let last = device.bus();
    let bridge = device.bridge();
    for bus in 0..=last {
        let (id, class) = (bridge.config_read(bus, 0, 4)?, bridge.config_read(bus, 8, 4)?);
        let kind = if bus < last { " bridge" } else { "" };
        let (vendor, device, revision) = (id & 0xffff, id >> 16, class & 0xff);
        println!("bus {bus}: {vendor:04x}:{device:04x} class {:06x} revision {revision:02x}{kind}", class >> 8);
    }
    for (id, at) in capabilities(bridge, last)? {
        let name = match id {
            1 => "power management",
            5 => "MSI",
            9 => "vendor-specific",
            0x10 => "PCI Express",
            0x11 => "MSI-X",
            _ => &format!("{id:#x}"),
        };
        println!("  capability {at:02x}: {name}");
        if id == 0x10 {
            let link = bridge.config_read(last, at + 0x12, 2)?;
            println!("    link Gen{} x{}", link & 15, link >> 4 & 63);
        }
    }
    for bar in bridge.pcie_bars(last)?.iter().filter(|bar| bar.size != 0) {
        let what = match (bar.is_io(), bar.is_64bit(), bar.is_prefetchable()) {
            (true, ..) => "I/O",
            (_, true, true) => "64-bit prefetchable",
            (_, true, false) => "64-bit",
            (_, false, true) => "32-bit prefetchable",
            _ => "32-bit",
        };
        println!("  BAR{}: {} bytes, {what}", bar.index, bar.size);
    }
    let mut space = Vec::new();
    for register in (0..256).step_by(4) {
        space.extend(bridge.config_read(last, register, 4)?.to_le_bytes());
    }
    hexdump(&space, 0);
    Ok(())
}

fn main() -> ExitCode {
    xbctl_cli::main(USAGE, run)
}
