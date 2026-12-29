// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 Jiyong Youn (hletrd), Xylolabs Inc.
//! Errors as the negative error numbers of C.
use libc::c_int;
use xbridge::{Error, Result};

const NUMBERS: [(Error, c_int); 16] = [
    (Error::InvalidArgument, libc::EINVAL),
    (Error::Io, libc::EIO),
    (Error::NoDevice, libc::ENODEV),
    (Error::NotFound, libc::ENOENT),
    (Error::AccessDenied, libc::EACCES),
    (Error::Busy, libc::EBUSY),
    (Error::Timeout, libc::ETIMEDOUT),
    (Error::Stall, libc::EPIPE),
    (Error::Canceled, libc::ECANCELED),
    (Error::Overflow, libc::EOVERFLOW),
    (Error::NoMemory, libc::ENOMEM),
    (Error::Protocol, libc::EPROTO),
    (Error::Retry, libc::EAGAIN),
    (Error::OutOfRange, libc::ERANGE),
    (Error::NotConfigured, libc::ENXIO),
    (Error::NotSupported, libc::ENOTSUP),
];

/// The return value for an error.
pub(crate) fn code(error: Error) -> c_int {
    match error {
        Error::Os(number) => number.saturating_neg(),
        _ => -NUMBERS.iter().find(|(known, _)| *known == error).map_or(libc::EIO, |(_, number)| *number),
    }
}

/// The error behind a return value of a callback.
pub(crate) fn error(code: c_int) -> Error {
    let number = code.saturating_neg();
    NUMBERS.iter().find(|(_, known)| *known == number).map_or(Error::Os(number), |(error, _)| *error)
}

/// The return value for a result.
pub fn status(result: Result<()>) -> c_int {
    result.map_or_else(code, |()| 0)
}
