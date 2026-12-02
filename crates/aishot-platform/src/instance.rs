//! Single instance: only one AIShot runs per user. A second launch tells the running one to show
//! itself, then exits.
//!
//! Lock: a file in the user-only data folder, held open with an exclusive OS lock for the life
//! of the process (released automatically if the process dies). Signal: the second instance
//! creates `show.request`; the running instance watches for it.

use std::fs::File;
use std::path::{Path, PathBuf};

pub const LOCK_FILE: &str = "aishot.lock";
pub const SHOW_REQUEST: &str = "show.request";

/// Held by the running instance. Dropping it releases the lock.
pub struct InstanceGuard {
    _file: File,
    show_request: PathBuf,
}

pub enum Acquire {
    /// This process is the only instance.
    First(InstanceGuard),
    /// Another instance is running; it was asked to show itself.
    AlreadyRunning,
}

pub fn acquire(data_dir: &Path) -> std::io::Result<Acquire> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(LOCK_FILE);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    let show_request = data_dir.join(SHOW_REQUEST);
    match file.try_lock() {
        Ok(()) => {
            let _ = std::fs::remove_file(&show_request);
            Ok(Acquire::First(InstanceGuard {
                _file: file,
                show_request,
            }))
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            std::fs::write(&show_request, b"show")?;
            Ok(Acquire::AlreadyRunning)
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

impl InstanceGuard {
    /// True once per second-launch; the request file is consumed.
    pub fn take_show_request(&self) -> bool {
        std::fs::remove_file(&self.show_request).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_signals_the_first() {
        let d = tempfile::tempdir().unwrap();
        let Acquire::First(guard) = acquire(d.path()).unwrap() else {
            panic!("first acquire must win");
        };
        assert!(!guard.take_show_request());
        assert!(matches!(
            acquire(d.path()).unwrap(),
            Acquire::AlreadyRunning
        ));
        assert!(guard.take_show_request());
        assert!(!guard.take_show_request(), "request is consumed once");
        drop(guard);
        assert!(matches!(acquire(d.path()).unwrap(), Acquire::First(_)));
    }
}
