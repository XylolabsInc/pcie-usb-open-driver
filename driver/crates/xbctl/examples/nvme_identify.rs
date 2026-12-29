// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Ask an NVMe controller for its identify data.
use std::process::ExitCode;
use xbctl_cli::{Args, Exit, usage};
use xbridge::{Device, Driver};
use xbridge_model::Model;
use xbridge_nvme::Nvme;

const USAGE: &str = "nvme_identify (-d BUS:ADDRESS | --emulator)\n
Ask an NVMe controller for its identify data, with its queues and the answer in the memory of the dock.
Resets the controller and turns it off again at the end. Nothing is read from or written to the disk.";

fn run() -> Result<(), Exit> {
    let args = Args::parse()?;
    if !args.rest.is_empty() {
        return Err(usage("too many arguments"));
    }
    let mut device = Device::find(args.connect(Model::nvme)?)?;
    let nvme = Nvme::attach(&mut device)?;
    let identity = nvme.identity().clone();
    nvme.stop()?;
    println!("model     {}\nserial    {}\nfirmware  {}", identity.model, identity.serial, identity.firmware);
    match identity.capacity {
        0 => println!("capacity  not reported"),
        bytes => println!("capacity  {bytes} bytes"),
    }
    println!("namespaces {}", identity.namespaces);
    Ok(())
}

fn main() -> ExitCode {
    xbctl_cli::main(USAGE, run)
}
