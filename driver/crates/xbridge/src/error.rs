// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use std::fmt;

/// Result of a call to the dock.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// An address, offset or size is out of range or not aligned. Nothing was sent.
    InvalidArgument,
    /// This session takes no more transfers of this kind, because an earlier one failed. Nothing was sent.
    Stopped,
    /// No dock, or no PCIe device behind it.
    NoDevice,
    /// The device has no such capability.
    NotFound,
    /// The user may not open the dock.
    AccessDenied,
    /// Another program has the dock, or a bulk read of this session still waits. Nothing was sent.
    Busy,
    /// No answer in time.
    Timeout,
    /// A transfer failed or was too short.
    Io,
    /// The dock refused the request.
    Stall,
    /// The transfer was canceled.
    Canceled,
    /// More data than asked for.
    Overflow,
    /// Not enough memory.
    NoMemory,
    /// The device refused the packet, or an answer makes no sense.
    Protocol,
    /// The device is still starting and wants the request again later.
    Retry,
    /// The BARs do not fit into the windows of the bridges.
    OutOfRange,
    /// The eDMA is not configured.
    NotConfigured,
    /// The system or the build cannot do this.
    NotSupported,
    /// Any other error number of a [`Transport`](crate::Transport).
    Os(i32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::InvalidArgument => "invalid address, offset or size",
            Error::Stopped => "no more bulk transfers after a failed one: switch the dock off and on",
            Error::NoDevice => "no device",
            Error::NotFound => "not found",
            Error::AccessDenied => "permission denied",
            Error::Busy => "the dock is in use by another program or a waiting bulk read",
            Error::Timeout => "no answer in time",
            Error::Io => "input/output error",
            Error::Stall => "the dock refused the request",
            Error::Canceled => "transfer canceled",
            Error::Overflow => "more data than asked for",
            Error::NoMemory => "not enough memory",
            Error::Protocol => "the device refused the request",
            Error::Retry => "the device is still starting",
            Error::OutOfRange => "the BARs do not fit into the windows of the bridges",
            Error::NotConfigured => "the eDMA is not configured",
            Error::NotSupported => "not supported",
            Error::Os(code) => return write!(f, "error {code}"),
        })
    }
}

impl std::error::Error for Error {}
