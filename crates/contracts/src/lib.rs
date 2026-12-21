//! Shared cross-subsystem types, traits, errors, and IPC schemas.
//!
//! Per the ROSP Master Specification (Agent Execution Protocol §1),
//! shared traits, types, errors, and IPC schemas live in `crates/contracts/`
//! and are defined before any cross-crate feature is built.

use std::fmt;

/// Universal result type used across ROSP crates.
pub type Result<T> = core::result::Result<T, RospError>;

/// Top-level error carried across subsystem boundaries.
///
/// Every subsystem (dex-format, apk-format, binder, zygote, ...) maps its
/// domain errors into this enum so callers handle one error type everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RospError {
    /// The requested feature is not supported in this build.
    Unsupported {
        subsystem: &'static str,
        detail: &'static str,
    },
    /// File magic / signature did not match the expected value.
    BadMagic {
        expected: &'static str,
        found: Vec<u8>,
    },
    /// The buffer ended before the expected number of bytes could be read.
    Truncated { expected: usize, found: usize },
    /// An offset or length fell outside the containing buffer.
    OutOfBounds { offset: usize, len: usize },
    /// A field failed structural validation (bad version, encoding, etc.).
    Invalid {
        field: &'static str,
        reason: &'static str,
    },
    /// Underlying I/O failure (message only, since `std::io::Error` is not
    /// `Clone`/`Eq`).
    Io { source: String },
}

impl fmt::Display for RospError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RospError::Unsupported { subsystem, detail } => {
                write!(f, "unsupported {subsystem}: {detail}")
            }
            RospError::BadMagic { expected, found } => {
                write!(f, "bad magic: expected {:?}, found {:?}", expected, found)
            }
            RospError::Truncated { expected, found } => {
                write!(f, "truncated: expected {expected} bytes, found {found}")
            }
            RospError::OutOfBounds { offset, len } => {
                write!(f, "out of bounds: offset {offset} exceeds length {len}")
            }
            RospError::Invalid { field, reason } => {
                write!(f, "invalid {field}: {reason}")
            }
            RospError::Io { source } => write!(f, "io error: {source}"),
        }
    }
}

impl std::error::Error for RospError {}

impl From<std::io::Error> for RospError {
    fn from(source: std::io::Error) -> Self {
        RospError::Io {
            source: source.to_string(),
        }
    }
}

/// One network flow attributed to a UID/PID (ADR-0001: Data-Flow Transparency).
///
/// Every outbound TCP/UDP/DNS flow and LAN probe is tagged with its owning
/// UID/PID so the OS and the user can audit it and kill it with one tap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowEvent {
    pub uid: u32,
    pub pid: u32,
    pub protocol: FlowProtocol,
    pub local_address: std::net::IpAddr,
    pub local_port: u16,
    pub remote_address: std::net::IpAddr,
    pub remote_port: u16,
    pub direction: FlowDirection,
    pub bytes_transferred: u64,
    pub timestamp_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowProtocol {
    Tcp,
    Udp,
    Dns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowDirection {
    Egress,
    Ingress,
}
