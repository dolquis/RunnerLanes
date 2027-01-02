//! One supervisor per machine.

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::sync::Arc;

/// An exclusive lock on a file, held until this value and every
/// [record](crate::record::OpenRecord) opened under it are dropped.
///
/// The operating system releases it when the process ends, so a crash leaves
/// no stale lock. It says nothing about the slot. A worker can outlive its
/// supervisor, and only the saved record shows whether the slot is free.
pub struct SupervisorLock {
    _file: Arc<File>,
}

impl fmt::Debug for SupervisorLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A file's own output can contain its path.
        f.write_str("SupervisorLock(..)")
    }
}

#[derive(Debug)]
pub enum LockError {
    /// Another supervisor is running.
    Held,
    Io(io::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Error text from the system can contain a local path.
        match self {
            Self::Held => f.write_str("supervisor_already_running"),
            Self::Io(error) => write!(f, "lock_unavailable: {:?}", error.kind()),
        }
    }
}

impl std::error::Error for LockError {}

impl SupervisorLock {
    /// Take the lock without waiting. Use one fixed path for the machine, and
    /// keep the record in a different file, because a locked file cannot be
    /// read through another handle on Windows. Never delete the file.
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(LockError::Io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                _file: Arc::new(file),
            }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held),
            Err(TryLockError::Error(error)) => Err(LockError::Io(error)),
        }
    }

    /// Keep the lock for as long as a record can be written.
    pub(crate) fn share(&self) -> Self {
        Self {
            _file: Arc::clone(&self._file),
        }
    }
}
