// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Dump blocks of an NVMe drive.
use std::process::ExitCode;
use xbctl_cli::{Args, Exit, hexdump, number, usage};
use xbridge::{Device, Driver};
use xbridge_model::Model;
use xbridge_nvme::Nvme;

const USAGE: &str = "nvme_read (-d BUS:ADDRESS | --emulator) [BLOCK [COUNT]]\n
Dump COUNT blocks of the first namespace of an NVMe drive, by default its first block. Nothing is written to the disk.";

/// A small disk whose blocks begin with their number.
fn model() -> Model {
    let mut disk = vec![0; 1 << 20];
    for (number, block) in disk.chunks_mut(512).enumerate() {
        let text = format!("block {number}");
        block[..text.len()].copy_from_slice(text.as_bytes());
    }
    Model::nvme_disk(disk)
}

fn run() -> Result<(), Exit> {
    let args = Args::parse()?;
    let positive = |text: &String| u64::try_from(number(text)?).map_err(|_| usage("numbers from 0 on"));
    let (first, count) = match &args.rest[..] {
        [] => (0, 1),
        [first] => (positive(first)?, 1),
        [first, count] => (positive(first)?, positive(count)?),
        _ => return Err(usage("too many arguments")),
    };
    if count > 2048 {
        return Err(usage("at most 2048 blocks"));
    }
    let mut device = Device::find(args.connect(model)?)?;
    let mut nvme = Nvme::attach(&mut device)?;
    let mut disk = nvme.disk(1)?;
    let mut data = vec![0; count as usize * disk.block_size()];
    disk.read(first, &mut data)?;
    let start = u128::from(first) * disk.block_size() as u128;
    nvme.stop()?;
    hexdump(&data, start);
    Ok(())
}

fn main() -> ExitCode {
    xbctl_cli::main(USAGE, run)
}
