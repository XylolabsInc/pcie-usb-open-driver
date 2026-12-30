// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use crate::{Error, PAGE, Result};

/// What an NVMe controller says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// Model number.
    pub model: String,
    /// Serial number.
    pub serial: String,
    /// Firmware revision.
    pub firmware: String,
    /// Capacity in bytes, 0 if the controller does not report it.
    pub capacity: u128,
    /// Highest number of a namespace.
    pub namespaces: u32,
    /// Most bytes that one command moves, if there is a limit.
    pub largest_transfer: Option<usize>,
}

fn text(field: &[u8]) -> String {
    let text: String =
        field.iter().map(|&c| if c.is_ascii() { char::from(c) } else { char::REPLACEMENT_CHARACTER }).collect();
    text.trim().into()
}

impl Identity {
    pub(crate) fn parse(data: &[u8; PAGE]) -> Self {
        let limit = u32::from(data[77]);
        Self {
            serial: text(&data[4..24]),
            model: text(&data[24..64]),
            firmware: text(&data[64..72]),
            capacity: u128::from_le_bytes(data[280..296].try_into().unwrap()),
            namespaces: u32::from_le_bytes(data[516..520].try_into().unwrap()),
            largest_transfer: if limit == 0 { None } else { PAGE.checked_shl(limit).filter(|&n| n >= PAGE) },
        }
    }
}

/// A namespace and its format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Namespace {
    /// Number of the namespace.
    pub number: u32,
    /// Size in blocks.
    pub blocks: u64,
    /// Bytes in a block.
    pub block_size: usize,
}

impl Namespace {
    pub(crate) fn parse(number: u32, data: &[u8; PAGE]) -> Result<Self> {
        let blocks = u64::from_le_bytes(data[..8].try_into().unwrap());
        if blocks == 0 {
            return Err(Error::Unsupported("no such namespace"));
        }
        let format = usize::from(data[26] & 15 | data[26] >> 1 & 0x30);
        let format = u32::from_le_bytes(data[128 + 4 * format..][..4].try_into().unwrap());
        let shift = format >> 16 & 0xff;
        if !(9..=12).contains(&shift) || format & 0xffff != 0 {
            return Err(Error::Unsupported("only blocks of 512 to 4096 bytes without metadata"));
        }
        Ok(Self { number, blocks, block_size: 1 << shift })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdts_shift_bounds() {
        let mut data = [0; PAGE];
        // Zero means unlimited.
        data[77] = 0;
        assert_eq!(Identity::parse(&data).largest_transfer, None);
        // Normal transfer limit.
        data[77] = 4;
        assert_eq!(Identity::parse(&data).largest_transfer, Some(PAGE << 4));
        // Largest value that still fits in usize.
        let top = usize::BITS - PAGE.ilog2();
        data[77] = (top - 1) as u8;
        assert_eq!(Identity::parse(&data).largest_transfer, Some(1 << (usize::BITS - 1)));
        // Wrap-around (non-zero bits shifted out of usize) and too large.
        for mdts in [top as u8, (usize::BITS - 1) as u8, usize::BITS as u8, u8::MAX] {
            data[77] = mdts;
            assert_eq!(Identity::parse(&data).largest_transfer, None, "mdts={mdts}");
        }
    }
}
