// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
use std::fmt;

/// Why a call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The dock or the PCIe side.
    Bridge(xbridge::Error),
    /// The controller ended a command with this status: status code in the low byte, its type above.
    Status(u16),
    /// A completion does not belong to the command that runs.
    WrongCompletion,
    /// The controller reports a fatal error.
    Fatal,
    /// The controller did not get ready in time.
    Timeout(&'static str),
    /// The driver cannot work with this controller or namespace.
    Unsupported(&'static str),
    /// Blocks beyond the end, or a size that is no multiple of the block size.
    InvalidRange,
    /// [`Disk::allow_writes`](crate::Disk::allow_writes) was not called.
    ReadOnly,
    /// An earlier command got no answer, so the queue takes no more.
    Stopped,
}

impl From<xbridge::Error> for Error {
    fn from(error: xbridge::Error) -> Self {
        Self::Bridge(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bridge(error) => error.fmt(f),
            Self::Status(status) => write!(f, "the command failed with status {status:04x}"),
            Self::WrongCompletion => f.write_str("a completion does not belong to the command that runs"),
            Self::Fatal => f.write_str("the controller reports a fatal error"),
            Self::Timeout(what) | Self::Unsupported(what) => f.write_str(what),
            Self::InvalidRange => f.write_str("not a range of blocks on this disk"),
            Self::ReadOnly => f.write_str("the disk is open for reading only"),
            Self::Stopped => f.write_str("the queue stopped after a command without an answer"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bridge(error) => Some(error),
            _ => None,
        }
    }
}
