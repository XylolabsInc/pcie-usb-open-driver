// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Map the BARs of the device and dump a part of one of them.
use std::process::ExitCode;
use xbctl_cli::{Args, Exit, hexdump, number, usage};
use xbridge::Device;
use xbridge_model::Model;

const USAGE: &str = "bar (-d BUS:ADDRESS | --emulator) BAR [OFFSET [SIZE]]\n
Map the BARs of the device and dump a part of one of them, by default its first 64 bytes.
Reading a register can have side effects, and some addresses never answer: start where the documentation of your device
says it is safe.";

fn run() -> Result<(), Exit> {
    let args = Args::parse()?;
    let (index, offset, size) = match &args.rest[..] {
        [bar] => (bar, 0, 64),
        [bar, offset] => (bar, number(offset)?, 64),
        [bar, offset, size] => (bar, number(offset)?, number(size)?),
        _ => return Err(usage("give a BAR, and an offset and a size if you like")),
    };
    let index = index.parse::<usize>().ok().filter(|&bar| bar < 6).ok_or_else(|| usage("BAR is 0 to 5"))?;
    let mut device = Device::find(args.connect(Model::new)?)?;
    let bar = device.map()?[index];
    if !bar.is_memory() {
        return Err(usage(format!("BAR{index} is not a memory BAR")));
    }
    let inside = offset % 4 == 0 && size % 4 == 0 && offset >= 0 && size > 0;
    if !inside || offset.checked_add(size).is_none_or(|end| end as u64 > bar.size) {
        let bytes = bar.size;
        return Err(usage(format!("offset and size are multiples of 4 inside the {bytes} bytes of BAR{index}")));
    }
    // Single reads have a time limit in the dock. Device::read streams and is faster, for memory that is known to
    // answer.
    let mut data = Vec::new();
    for at in (offset as u64..(offset + size) as u64).step_by(4) {
        data.extend(device.read32(index, at)?.to_le_bytes());
    }
    hexdump(&data, offset as u128);
    Ok(())
}

fn main() -> ExitCode {
    xbctl_cli::main(USAGE, run)
}
