// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Whole milliseconds on a clock that never goes back.
pub(crate) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Between two polls.
pub(crate) fn pause() {
    std::thread::sleep(Duration::from_micros(100));
}
