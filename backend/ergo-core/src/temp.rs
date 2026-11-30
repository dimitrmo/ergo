//! The temp folder for large downloads, with a shared size budget.
//!
//! Each run's files stay until the run ends, and many runs can download at
//! once, so a per-step size limit alone could still fill the data disk, which
//! SQLite shares. Writers reserve bytes here before writing them: the total
//! across all runs stays under `limit`, and the disk keeps `keep_free` bytes
//! free. A run's reservation is released when its files are deleted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Free space checks cost a syscall, so a run checks again only after
/// writing this much since its last check.
const FREE_CHECK_EVERY: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TempFull {
    /// All runs together would pass the temp budget.
    Budget { limit: u64, used: u64 },
    /// The data disk would drop below the free space ergo keeps.
    Disk { free: u64, keep_free: u64 },
}

impl std::fmt::Display for TempFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Budget { limit, used } => write!(
                f,
                "temp space is full: downloads in progress already use {} of the {} limit (temp_space_mb)",
                mb(*used),
                mb(*limit)
            ),
            Self::Disk { free, keep_free } => write!(
                f,
                "the data disk is almost full ({} free); ergo keeps {} free for its database",
                mb(*free),
                mb(*keep_free)
            ),
        }
    }
}

fn mb(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1024 * 1024))
}

#[derive(Default)]
struct Usage {
    bytes: u64,
    /// `bytes` when free space was last checked.
    checked_at: Option<u64>,
}

pub struct TempSpace {
    dir: PathBuf,
    limit: u64,
    keep_free: u64,
    runs: Mutex<HashMap<String, Usage>>,
}

impl TempSpace {
    pub fn new(dir: PathBuf, limit: u64, keep_free: u64) -> Self {
        Self {
            dir,
            limit,
            keep_free,
            runs: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Bytes reserved by all runs.
    pub fn used(&self) -> u64 {
        self.runs.lock().unwrap().values().map(|u| u.bytes).sum()
    }

    /// Reserves `bytes` for `run_id` before they are written; nothing is
    /// reserved when it fails.
    pub fn reserve(&self, run_id: &str, bytes: u64) -> Result<(), TempFull> {
        let mut runs = self.runs.lock().unwrap();
        let used: u64 = runs.values().map(|u| u.bytes).sum();
        if used + bytes > self.limit {
            return Err(TempFull::Budget {
                limit: self.limit,
                used,
            });
        }
        let usage = runs.entry(run_id.to_string()).or_default();
        let due = usage
            .checked_at
            .is_none_or(|at| usage.bytes + bytes >= at + FREE_CHECK_EVERY);
        if due && self.keep_free > 0 {
            // Look ahead by a whole check interval, so the disk can't drop
            // below the floor before the next check.
            if let Some(free) = free_space(&self.dir)
                && free < self.keep_free + bytes.max(FREE_CHECK_EVERY)
            {
                if usage.bytes == 0 {
                    runs.remove(run_id);
                }
                return Err(TempFull::Disk {
                    free,
                    keep_free: self.keep_free,
                });
            }
            usage.checked_at = Some(usage.bytes);
        }
        usage.bytes += bytes;
        Ok(())
    }

    /// Gives back bytes whose file was deleted before the run ended.
    pub fn give_back(&self, run_id: &str, bytes: u64) {
        let mut runs = self.runs.lock().unwrap();
        if let Some(usage) = runs.get_mut(run_id) {
            usage.bytes = usage.bytes.saturating_sub(bytes);
            usage.checked_at = usage.checked_at.map(|at| at.min(usage.bytes));
        }
    }

    /// Drops everything `run_id` reserved; its files are gone.
    pub fn release(&self, run_id: &str) {
        self.runs.lock().unwrap().remove(run_id);
    }
}

/// Bytes available to ergo on the file system holding `dir`.
#[cfg(unix)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a valid C string and `st` is written by statvfs
    // before it is read, only when the call succeeds.
    let st = unsafe {
        if libc::statvfs(path.as_ptr(), st.as_mut_ptr()) != 0 {
            return None;
        }
        st.assume_init()
    };
    #[allow(clippy::unnecessary_cast)] // the field types differ by platform
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(not(unix))]
fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(limit: u64) -> TempSpace {
        TempSpace::new(std::env::temp_dir(), limit, 0)
    }

    #[test]
    fn the_budget_is_shared_by_all_runs() {
        let s = space(100);
        s.reserve("a", 60).unwrap();
        assert_eq!(
            s.reserve("b", 50),
            Err(TempFull::Budget {
                limit: 100,
                used: 60
            })
        );
        s.reserve("b", 40).unwrap();
        assert_eq!(s.used(), 100);
        s.release("a");
        s.reserve("b", 60).unwrap();
        assert_eq!(s.used(), 100);
    }

    #[test]
    fn give_back_frees_part_of_a_run() {
        let s = space(100);
        s.reserve("a", 80).unwrap();
        s.give_back("a", 50);
        s.reserve("b", 70).unwrap();
        s.give_back("missing", 10);
        assert_eq!(s.used(), 100);
    }

    #[test]
    fn keeps_free_space_on_the_disk() {
        let free = free_space(&std::env::temp_dir()).expect("statvfs works here");
        let s = TempSpace::new(std::env::temp_dir(), u64::MAX / 4, free);
        match s.reserve("a", 1) {
            Err(TempFull::Disk { keep_free, .. }) => assert_eq!(keep_free, free),
            other => panic!("expected Disk, got {other:?}"),
        }
        assert_eq!(s.used(), 0, "a refused reservation keeps nothing");
        assert!(
            TempFull::Disk {
                free: 10 << 20,
                keep_free: 256 << 20
            }
            .to_string()
            .contains("10 MB free")
        );
    }
}
