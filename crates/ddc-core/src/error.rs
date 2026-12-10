use std::fmt;

use crate::DisplayId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No DDC backend exists for this operating system.
    UnsupportedPlatform,
    /// The backend exists but this part of it is not written yet.
    NotImplemented(&'static str),
    DisplayNotFound(DisplayId),
    /// Another display has the same identity and the two cannot be told
    /// apart, so neither is touched.
    AmbiguousDisplay(DisplayId),
    /// The transport refused the operation. `code` is the platform's raw error code.
    Io {
        op: &'static str,
        code: i64,
    },
    /// The display answered, but not with a valid reply to the request.
    InvalidReply(&'static str),
    /// The display says it does not support this VCP code.
    UnsupportedVcp(u8),
    /// The request's deadline passed before it produced a result.
    Timeout,
    /// A newer request for the same control replaced this one before it ran.
    Superseded,
    /// The worker was shut down before the request ran.
    WorkerStopped,
}

impl Error {
    /// Whether trying the same request again can reasonably succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Error::Io { .. } | Error::InvalidReply(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::UnsupportedPlatform => write!(f, "DDC/CI is not supported on this platform"),
            Error::NotImplemented(what) => write!(f, "not implemented: {what}"),
            Error::DisplayNotFound(id) => write!(f, "display {id} not found"),
            Error::AmbiguousDisplay(id) => write!(f, "display {id} cannot be told apart from an identical one"),
            Error::Io { op, code } => write!(f, "{op} failed (code {code:#x})"),
            Error::InvalidReply(why) => write!(f, "invalid DDC reply: {why}"),
            Error::UnsupportedVcp(code) => write!(f, "display does not support VCP {code:#04x}"),
            Error::Timeout => write!(f, "DDC request timed out"),
            Error::Superseded => write!(f, "replaced by a newer request"),
            Error::WorkerStopped => write!(f, "display worker stopped"),
        }
    }
}

impl std::error::Error for Error {}
