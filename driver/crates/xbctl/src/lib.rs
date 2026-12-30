// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! What `xbctl` and the examples share: arguments, the connection to a dock or to the software model, and a hex dump.
#![forbid(unsafe_code)]

use lexopt::{Arg, Parser, ValueExt};
use std::fmt::{self, Write};
use std::process::ExitCode;
use xbridge::Bridge;
use xbridge_model::Model;

/// Why a program ends early.
#[derive(Debug)]
pub enum Exit {
    /// Wrong arguments: status 2.
    Usage(String),
    /// Anything else: status 1.
    Failure(String),
    /// The user asked for the usage text.
    Help,
}

impl<E: std::error::Error> From<E> for Exit {
    fn from(error: E) -> Self {
        Self::Failure(error.to_string())
    }
}

/// Wrong arguments.
pub fn usage(message: impl fmt::Display) -> Exit {
    Exit::Usage(message.to_string())
}

/// Something else went wrong.
pub fn failure(message: impl fmt::Display) -> Exit {
    Exit::Failure(message.to_string())
}

/// Run a program and turn its result into messages and an exit status.
pub fn main(text: &str, run: impl FnOnce() -> Result<(), Exit>) -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Exit::Help) => {
            println!("{}", text.trim());
            ExitCode::SUCCESS
        }
        Err(Exit::Usage(message)) => {
            eprintln!("{}\n\nerror: {message}", text.trim());
            ExitCode::from(2)
        }
        Err(Exit::Failure(message)) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// The arguments of a program.
#[derive(Debug, Default)]
pub struct Args {
    /// BUS:ADDRESS after `-d`.
    pub device: Option<String>,
    /// `--emulator` was given.
    pub emulator: bool,
    /// PCIe bus of the modeled device.
    pub emulator_bus: Option<u8>,
    /// Everything else, in order.
    pub rest: Vec<String>,
}

impl Args {
    /// Read the command line. Options come before the other arguments, so that these may be negative numbers.
    pub fn parse() -> Result<Self, Exit> {
        let mut args = Self::default();
        let mut parser = Parser::from_env();
        while let Some(arg) = parser.next().map_err(usage)? {
            match arg {
                Arg::Short('h') | Arg::Long("help") => return Err(Exit::Help),
                Arg::Short('d') | Arg::Long("device") => args.device = Some(text(parser.value().map_err(usage)?)?),
                Arg::Long("emulator") => args.emulator = true,
                Arg::Long("emulator-bus") => match text(parser.value().map_err(usage)?)?.as_str() {
                    "2" => args.emulator_bus = Some(2),
                    "4" => args.emulator_bus = Some(4),
                    _ => return Err(usage("--emulator-bus is 2 or 4")),
                },
                Arg::Value(first) => {
                    args.rest.push(text(first)?);
                    for value in parser.raw_args().map_err(usage)? {
                        args.rest.push(text(value)?);
                    }
                }
                other => return Err(usage(other.unexpected())),
            }
        }
        if args.rest.iter().any(|arg| arg == "-h" || arg == "--help") {
            return Err(Exit::Help);
        }
        Ok(args)
    }

    /// Open the dock, or start a session on the model that `model` makes.
    pub fn connect(&self, model: impl FnOnce() -> Model) -> Result<Bridge, Exit> {
        match (&self.device, self.emulator) {
            (None, true) => Ok(Bridge::with_transport(model(), false)),
            (Some(device), false) => open(device),
            _ => Err(usage("give -d BUS:ADDRESS or --emulator")),
        }
    }
}

#[cfg(feature = "usb")]
fn open(device: &str) -> Result<Bridge, Exit> {
    let dock = device.parse().map_err(|_| usage("-d takes BUS:ADDRESS, as xbctl list prints it"))?;
    Ok(Bridge::open(dock)?)
}

#[cfg(not(feature = "usb"))]
fn open(_device: &str) -> Result<Bridge, Exit> {
    Err(xbridge::Error::NotSupported.into())
}

fn text(value: std::ffi::OsString) -> Result<String, Exit> {
    value.string().map_err(usage)
}

/// A number in decimal, or with 0x, 0o or 0b in front.
pub fn number(text: &str) -> Result<i64, Exit> {
    let (sign, digits) = text.strip_prefix('-').map_or((1, text), |digits| (-1, digits));
    let (radix, digits) = match digits.get(..2) {
        Some("0x" | "0X") => (16, &digits[2..]),
        Some("0o" | "0O") => (8, &digits[2..]),
        Some("0b" | "0B") => (2, &digits[2..]),
        _ => (10, digits),
    };
    let value = if digits.starts_with(['+', '-']) { None } else { i64::from_str_radix(digits, radix).ok() };
    value.map(|value| sign * value).ok_or_else(|| usage(format!("{text} is not a number")))
}

fn format_hexdump(data: &[u8], start: u128) -> String {
    let mut out = String::new();
    for (i, row) in data.chunks(16).enumerate() {
        let address = start.saturating_add(i as u128 * 16);
        let hex: Vec<_> = row.iter().map(|byte| format!("{byte:02x}")).collect();
        let text: String = row.iter().map(|&c| if (32..127).contains(&c) { char::from(c) } else { '.' }).collect();
        let _ = writeln!(out, "{address:06x}  {:47}  {text}", hex.join(" "));
    }
    out
}

/// Print bytes, 16 in a row, with their offset and as text.
pub fn hexdump(data: &[u8], start: u128) {
    print!("{}", format_hexdump(data, start));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexdump_zero_large_and_wrap() {
        assert_eq!(format_hexdump(&[], 0), "");
        let huge = u128::from(1u64 << 55) * 512;
        let out = format_hexdump(&[0; 32], huge);
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("10000000000000000  "));
        assert!(lines[1].starts_with("10000000000000010  "));
        let out = format_hexdump(&[0; 32], u128::from(u64::MAX - 15));
        let wrap: Vec<_> = out.lines().collect();
        assert!(wrap[0].starts_with("fffffffffffffff0  "));
        assert!(wrap[1].starts_with("10000000000000000  "));
        let out = format_hexdump(&[0; 32], u128::MAX - 8);
        let sat: Vec<_> = out.lines().collect();
        assert!(sat[1].starts_with("ffffffffffffffffffffffffffffffff  "));
    }
}
