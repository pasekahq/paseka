//! Helpers the garden's integration tests share: a clock the test sets and a scratch directory.
//! A test file adds its own methods to [`Scratch`] in an `impl Scratch` block of its own.

// Each test crate compiles this module and uses only a subset of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use paseka_garden::worker::Clock;

/// A clock the test sets, shared by every clone (the request path and the worker).
#[derive(Clone, Default)]
pub(crate) struct Fake(pub(crate) Rc<Cell<i64>>);

impl Fake {
    pub(crate) fn at(t: i64) -> Self {
        Self(Rc::new(Cell::new(t)))
    }
}

impl Clock for Fake {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

/// A fresh 0700 directory short enough for a socket path, removed on drop.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let temp = std::env::temp_dir();
        let base = if temp.as_os_str().len() <= 48 {
            temp
        } else {
            PathBuf::from("/tmp")
        };
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("paseka-garden-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn store(&self) -> PathBuf {
        self.0.join("garden.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
