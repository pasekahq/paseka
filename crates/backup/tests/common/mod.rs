//! A scratch account for the tests: a home, XDG directories apart from it, a module tree `srv`
//! and a `bin` directory first on `PATH`, all under cargo's target tmp directory.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use paseka_backup::Dirs;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_paseka-backup");

pub(crate) struct Root {
    pub(crate) path: PathBuf,
    pub(crate) dirs: Dirs,
    /// Module state outside the home.
    pub(crate) srv: PathBuf,
    /// First on `PATH` of [`Root::run`].
    pub(crate) bin: PathBuf,
}

impl Root {
    pub(crate) fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "paseka-backup-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        let dirs = Dirs {
            home: path.join("home"),
            config: path.join("xdg-config"),
            state: path.join("xdg-state"),
            cache: path.join("xdg-cache"),
        };
        for dir in [&dirs.home, &dirs.config, &dirs.state, &dirs.cache] {
            fs::create_dir_all(dir).expect("mkdir");
        }
        let root = Self {
            srv: path.join("srv"),
            bin: path.join("bin"),
            path,
            dirs,
        };
        fs::create_dir_all(&root.srv).expect("mkdir srv");
        fs::create_dir_all(&root.bin).expect("mkdir bin");
        root
    }

    pub(crate) fn backup_toml(&self, text: &str) -> PathBuf {
        let path = self.dirs.backup_toml();
        write(&path, text);
        path
    }

    pub(crate) fn manifest(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dirs.manifest_dir().join(name);
        write(&path, text);
        path
    }

    /// `paseka-backup ARGS` in this account's environment and nothing else.
    pub(crate) fn run(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .args(args)
            .env_clear()
            .env("HOME", &self.dirs.home)
            .env("XDG_CONFIG_HOME", &self.dirs.config)
            .env("XDG_STATE_HOME", &self.dirs.state)
            .env("XDG_CACHE_HOME", &self.dirs.cache)
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .output()
            .expect("run paseka-backup")
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// `path` as the binary prints it.
pub(crate) fn s(path: &Path) -> String {
    path.display().to_string()
}

/// The stdout lines of a run.
pub(crate) fn stdout(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The stderr of a run as text.
pub(crate) fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Writes `text` to `path`, making its parents.
pub(crate) fn write(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}
