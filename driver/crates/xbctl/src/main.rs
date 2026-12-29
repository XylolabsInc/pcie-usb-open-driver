// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Command line tool for a dock and the PCIe device behind it.
#![forbid(unsafe_code)]

mod json;

use json::Json;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use xbctl_cli::{Args, Exit, failure, number, usage};
use xbridge::{Bridge, Device, SRAM_XDATA};
use xbridge_model::{Model, Options};

const USAGE: &str = "
Look at a dock and at the PCIe device behind it.

  xbctl list                               the docks on USB, as BUS:ADDRESS
  xbctl -d BUS:ADDRESS info                firmware, USB speed, state of the PCIe link
  xbctl -d BUS:ADDRESS up                  power the slot, reset the device and wait for the link
  xbctl -d BUS:ADDRESS config              256 bytes of config space
  xbctl -d BUS:ADDRESS bars                sizes and addresses of the BARs
  xbctl -d BUS:ADDRESS peek BAR OFFSET     one 4-byte read
  xbctl -d BUS:ADDRESS poke BAR OFFSET VALUE
  xbctl -d BUS:ADDRESS sram                write 4 KiB into the dock's buffer and read them back
  xbctl -d BUS:ADDRESS latency [N]         time of N one-byte control reads

--emulator takes the place of -d and uses the software model, --emulator-bus 4 puts its device behind one more switch.";

enum Command {
    List,
    Info,
    Up,
    Config,
    Bars,
    Peek { bar: i64, offset: i64 },
    Poke { bar: i64, offset: i64, value: u32 },
    Sram,
    Latency { count: usize },
}

impl Command {
    fn parse(words: &[String]) -> Result<Self, Exit> {
        let words: Vec<_> = words.iter().map(String::as_str).collect();
        Ok(match words[..] {
            [] => return Err(usage("which command?")),
            ["list"] => Self::List,
            ["info"] => Self::Info,
            ["up"] => Self::Up,
            ["config"] => Self::Config,
            ["bars"] => Self::Bars,
            ["sram"] => Self::Sram,
            ["peek", bar, offset] => Self::Peek { bar: number(bar)?, offset: number(offset)? },
            ["poke", bar, offset, value] => Self::Poke {
                bar: number(bar)?,
                offset: number(offset)?,
                value: number(value)?.try_into().map_err(|_| usage("the value has 32 bits"))?,
            },
            ["latency"] => Self::Latency { count: 100 },
            ["latency", count] => match count.parse() {
                Ok(count @ 1..=10_000) => Self::Latency { count },
                _ => return Err(usage("N is 1 to 10000")),
            },
            [name, ..] => return Err(usage(format!("{name}: no such command, or the wrong number of arguments"))),
        })
    }

    fn run(self, bridge: Bridge) -> Result<Json, Exit> {
        match self {
            Self::List => unreachable!("needs no dock"),
            Self::Info => info(bridge),
            Self::Up => up(bridge),
            Self::Config => config(bridge),
            Self::Bars => bars(bridge),
            Self::Peek { bar, offset } => {
                let (mut device, bar, offset) = cell(bridge, bar, offset)?;
                Ok(Json::object([("value", format!("{:08x}", device.read32(bar, offset)?).into())]))
            }
            Self::Poke { bar, offset, value } => {
                let (mut device, bar, offset) = cell(bridge, bar, offset)?;
                device.write32(bar, offset, value)?;
                Ok(Json::object([]))
            }
            Self::Sram => sram(bridge),
            Self::Latency { count } => latency(bridge, count),
        }
    }
}

fn info(mut bridge: Bridge) -> Result<Json, Exit> {
    let state = bridge.link_state()?;
    Ok(Json::object([
        ("product", bridge.product().into()),
        ("usb_speed", (bridge.speed() as u64).into()),
        ("ltssm", format!("{state:02x}").into()),
    ]))
}

fn up(mut bridge: Bridge) -> Result<Json, Exit> {
    bridge.reset_slot(true)?;
    let end = Instant::now() + Duration::from_secs(5);
    while !bridge.link_is_up()? {
        if Instant::now() >= end {
            return Err(failure(format!("no link, LTSSM {:02x}", bridge.link_state()?)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(Json::object([("ltssm", format!("{:02x}", xbridge::LINK_UP).into())]))
}

fn config(bridge: Bridge) -> Result<Json, Exit> {
    let mut device = Device::find(bridge)?;
    let words = (0..256).step_by(4).map(|register| Ok(format!("{:08x}", device.config_read(register, 4)?).into()));
    let words = words.collect::<xbridge::Result<_>>()?;
    Ok(Json::object([("bus", u64::from(device.bus()).into()), ("dwords", Json::Array(words))]))
}

fn bars(bridge: Bridge) -> Result<Json, Exit> {
    let mut device = Device::find(bridge)?;
    let bus = device.bus();
    let bars = device.bridge().pcie_bars(bus)?;
    let list = bars.iter().filter(|bar| bar.size != 0).map(|bar| {
        Json::object([
            ("index", u64::from(bar.index).into()),
            ("address", format!("{:#x}", bar.address).into()),
            ("bytes", bar.size.into()),
            ("flags", u64::from(bar.flags).into()),
        ])
    });
    Ok(Json::object([("bus", u64::from(bus).into()), ("bars", Json::Array(list.collect()))]))
}

/// A register, after a look at the BARs.
fn cell(bridge: Bridge, bar: i64, offset: i64) -> Result<(Device, usize, u64), Exit> {
    let mut device = Device::find(bridge)?;
    let bars = device.map()?;
    let index = usize::try_from(bar).ok().filter(|&index| bars.get(index).is_some_and(|bar| bar.is_memory()));
    let index = index.ok_or_else(|| failure(format!("no memory BAR {bar}")))?;
    let offset = u64::try_from(offset).ok().filter(|&at| at.is_multiple_of(4) && at <= bars[index].size - 4);
    let offset = offset.ok_or_else(|| failure("the offset has to be a multiple of 4 inside the BAR"))?;
    Ok((device, index, offset))
}

fn sram(mut bridge: Bridge) -> Result<Json, Exit> {
    let pattern: Vec<u8> = (0..=255).cycle().take(4096).collect();
    bridge.sram_write(0, &pattern)?;
    let mut back = vec![0; pattern.len()];
    bridge.xdata_read(0, SRAM_XDATA, &mut back)?;
    if back != pattern {
        return Err(failure("the buffer returned other data"));
    }
    Ok(Json::object([("bytes", 4096.into()), ("equal", Json::Bool(true))]))
}

fn latency(mut bridge: Bridge, count: usize) -> Result<Json, Exit> {
    let mut times = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        bridge.link_state()?;
        times.push(start.elapsed().as_nanos() as f64 / 1000.0);
    }
    times.sort_by(f64::total_cmp);
    Ok(Json::object([
        ("count", (count as u64).into()),
        ("median_us", Json::Float(times[count / 2])),
        ("p99_us", Json::Float(times[(count - 1) * 99 / 100])),
    ]))
}

#[cfg(feature = "usb")]
fn list() -> Result<(), Exit> {
    let docks = xbridge::docks()?;
    if docks.is_empty() {
        println!("no dock with the open firmware");
    }
    docks.iter().for_each(|dock| println!("{dock}"));
    Ok(())
}

#[cfg(not(feature = "usb"))]
fn list() -> Result<(), Exit> {
    Err(xbridge::Error::NotSupported.into())
}

fn run() -> Result<(), Exit> {
    let args = Args::parse()?;
    let command = Command::parse(&args.rest)?;
    if let Command::List = command {
        return list();
    }
    let endpoint_bus = args.emulator_bus.unwrap_or(2);
    let bridge = args.connect(|| Model::with_options(Options { endpoint_bus, ..Options::default() }))?;
    println!("{}", command.run(bridge)?);
    Ok(())
}

fn main() -> ExitCode {
    xbctl_cli::main(USAGE, run)
}
