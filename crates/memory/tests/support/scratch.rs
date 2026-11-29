//! A scratch directory for an archive file, removed on drop, and the effective uid the archive
//! records as its caller; shared by `tests/archive.rs` and `tests/forest.rs`.

use std::fs;
use std::path::PathBuf;

/// A fresh directory named after the process and `name`, removed on drop.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("paseka-memory-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// The archive file under the directory's `store/`.
    pub(crate) fn file(&self) -> PathBuf {
        self.0.join("store").join("memory.archive")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The effective uid of the test process.
pub(crate) fn own() -> u32 {
    rustix::process::geteuid().as_raw()
}
