//! Bounded child-process configuration for future Blender/FFmpeg adapters.
//! Fixed argument lists are built in Rust; no shell string from model output
//! ever reaches a process.

use std::path::PathBuf;

/// Maximum allowed child-process timeout, in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 3600;
/// Maximum allowed captured-output cap, in bytes (64 MiB).
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessConfigError {
    EmptyName,
    EmptyBinary,
    ZeroTimeout,
    ZeroOutputCap,
    TimeoutTooLarge,
    OutputCapTooLarge,
}
impl std::fmt::Display for ProcessConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "process name must not be empty"),
            Self::EmptyBinary => write!(f, "process binary path must not be empty"),
            Self::ZeroTimeout => write!(f, "process timeout must be greater than zero"),
            Self::ZeroOutputCap => write!(f, "captured output cap must be greater than zero"),
            Self::TimeoutTooLarge => {
                write!(
                    f,
                    "process timeout exceeds maximum of {MAX_TIMEOUT_SECS} seconds"
                )
            }
            Self::OutputCapTooLarge => {
                write!(
                    f,
                    "captured output cap exceeds maximum of {MAX_OUTPUT_BYTES} bytes"
                )
            }
        }
    }
}
impl std::error::Error for ProcessConfigError {}

/// One named external binary with hard bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessConfig {
    pub name: String,
    pub binary: PathBuf,
    pub timeout_secs: u64,
    pub max_output_bytes: usize,
}
impl ProcessConfig {
    pub fn new(
        name: impl Into<String>,
        binary: impl Into<PathBuf>,
        timeout_secs: u64,
        max_output_bytes: usize,
    ) -> Result<Self, ProcessConfigError> {
        let name = name.into();
        let binary = binary.into();
        if name.trim().is_empty() {
            return Err(ProcessConfigError::EmptyName);
        }
        if binary.as_os_str().is_empty() {
            return Err(ProcessConfigError::EmptyBinary);
        }
        if timeout_secs == 0 {
            return Err(ProcessConfigError::ZeroTimeout);
        }
        if timeout_secs > MAX_TIMEOUT_SECS {
            return Err(ProcessConfigError::TimeoutTooLarge);
        }
        if max_output_bytes == 0 {
            return Err(ProcessConfigError::ZeroOutputCap);
        }
        if max_output_bytes > MAX_OUTPUT_BYTES {
            return Err(ProcessConfigError::OutputCapTooLarge);
        }
        Ok(Self {
            name,
            binary,
            timeout_secs,
            max_output_bytes,
        })
    }
}
