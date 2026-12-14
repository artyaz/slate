//! Bounded child-process configuration for future Blender/FFmpeg adapters.
//! Fixed argument lists are built in Rust; no shell string from model output
//! ever reaches a process.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessConfigError {
    EmptyName,
    EmptyBinary,
    ZeroTimeout,
    ZeroOutputCap,
}
impl std::fmt::Display for ProcessConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "process name must not be empty"),
            Self::EmptyBinary => write!(f, "process binary path must not be empty"),
            Self::ZeroTimeout => write!(f, "process timeout must be greater than zero"),
            Self::ZeroOutputCap => write!(f, "captured output cap must be greater than zero"),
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
        if max_output_bytes == 0 {
            return Err(ProcessConfigError::ZeroOutputCap);
        }
        Ok(Self {
            name,
            binary,
            timeout_secs,
            max_output_bytes,
        })
    }
}
