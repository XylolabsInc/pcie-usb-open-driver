// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! `xbctl` on the software model.
use std::process::Command;

/// The output of `xbctl`, which has to end with this status.
fn xbctl(status: i32, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_xbctl")).args(args).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?}: {text}{}", String::from_utf8_lossy(&output.stderr));
    text
}

fn emulator(args: &[&str]) -> String {
    xbctl(0, &[&["--emulator"], args].concat())
}

#[test]
fn commands() {
    assert!(emulator(&["info"]).contains("\"ltssm\": \"78\""));
    assert_eq!(emulator(&["up"]), "{\n \"ltssm\": \"78\"\n}\n");
    assert!(emulator(&["sram"]).contains("\"equal\": true"));
    assert!(emulator(&["latency", "3"]).contains("\"count\": 3"));
    assert_eq!(emulator(&["poke", "3", "0x10", "0x12345678"]), "{}\n");
    assert_eq!(emulator(&["peek", "0", "0x3ffffc"]), "{\n \"value\": \"00000000\"\n}\n");
    for bus in ["2", "4"] {
        let config = emulator(&["--emulator-bus", bus, "config"]);
        assert!(config.contains(&format!("\"bus\": {bus},")) && config.contains("\"00011234\""));
    }
    let bars = emulator(&["bars"]);
    for bytes in [0x40_0000, 0x2000, 0x8000, 64] {
        assert!(bars.contains(&format!("\"bytes\": {bytes}")), "{bars}");
    }
}

#[test]
fn refusals() {
    xbctl(2, &["info"]);
    xbctl(2, &["--emulator", "-d", "1:2", "info"]);
    for place in [["4", "0"], ["1", "0"], ["6", "0"], ["2", "2"], ["2", "0x2000"], ["2", "-4"]] {
        xbctl(1, &["--emulator", "peek", place[0], place[1]]);
    }
}
