//! Checked, one-shot age retention. Storage decides which namespace it owns.
use kirin_core::{Error, Result};
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
pub struct SpillCleanup {
    cutoff: Option<SystemTime>,
}
impl SpillCleanup {
    /// Zero disables cleanup. Expire only modification times strictly before
    /// `now - period_days`; boundary timestamps and future files remain.
    pub fn try_new(period_days: u64, now: SystemTime) -> Result<Self> {
        check_days(period_days)?;
        let cutoff = if period_days == 0 {
            None
        } else {
            Some(
                now.checked_sub(Duration::from_secs(period_days * 86400))
                    .ok_or_else(|| Error::Invalid("spill cleanup cutoff".into()))?,
            )
        };
        Ok(Self { cutoff })
    }
    pub fn cutoff(&self) -> Option<SystemTime> {
        self.cutoff
    }
}
pub(crate) fn check_days(days: u64) -> Result<u32> {
    u32::try_from(days).map_err(|_| Error::Invalid("spill cleanup period days".into()))
}

/// Best-effort observations, with no file names or payloads. Unsafe or unrelated
/// entries are skipped; individual filesystem failures do not stop the sweep.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SpillCleanupReport {
    pub(crate) deleted_files: usize,
    pub(crate) pruned_sessions: usize,
    pub(crate) skipped: usize,
    pub(crate) failures: usize,
}
impl SpillCleanupReport {
    #[cfg(unix)]
    pub(crate) fn empty() -> Self {
        Self {
            deleted_files: 0,
            pruned_sessions: 0,
            skipped: 0,
            failures: 0,
        }
    }
    pub fn deleted_files(&self) -> usize {
        self.deleted_files
    }
    pub fn pruned_sessions(&self) -> usize {
        self.pruned_sessions
    }
    pub fn skipped(&self) -> usize {
        self.skipped
    }
    pub fn failures(&self) -> usize {
        self.failures
    }
}
