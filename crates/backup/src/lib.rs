//! `paseka-backup`: one backup of paseka's modules over restic (ADR-0118). This crate holds the
//! decoder of `backup.toml` and of the module manifests, the core's built-in manifest, `plan`, the
//! spool, the database copies, the run of `backup` with restic, its retention and check, `init`,
//! `snapshots`, `restore` and `restore-test`, the Litestream config of the replicated databases,
//! the age key of their replicas, `replicate` and `replica-restore`, which run Litestream,
//! `replica-watch` and `replica-check`, which watch and check the replicas; the repository `r2`
//! comes from the stash entry `CLOUDFLARE_R2_BACKUP` (ADR-0163), whose bucket `r2-bucket` sets; a
//! night over `[budget]` is a warning to the owner inbox (ADR-0176).

use std::ffi::OsString;
use std::fs::{DirBuilder, File};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub mod age;
pub mod bucket;
pub mod budget;
mod child;
mod command;
pub mod config;
pub mod copy;
pub mod day;
pub mod inbox;
pub mod init;
pub mod litestream;
pub mod pattern;
pub mod plan;
pub mod replica;
pub mod replicate;
pub mod restic;
pub mod restore;
pub mod rows;
pub mod run;
mod shadow;
pub mod spool;
pub mod sqlite;

/// The account's directories every path of the backup is resolved against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `$HOME`, the `~` of the config files.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
    pub config: PathBuf,
    /// `$XDG_STATE_HOME`, else `$HOME/.local/state`.
    pub state: PathBuf,
    /// `$XDG_CACHE_HOME`, else `$HOME/.cache`.
    pub cache: PathBuf,
    /// `paseka.toml` as every module finds it, which names the stash of the R2 target.
    pub paseka_toml: PathBuf,
}

impl Dirs {
    /// The directories from `env`; an XDG variable that is empty or relative counts as unset.
    ///
    /// # Errors
    /// `HOME` unset or not absolute.
    pub fn from_env(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, String> {
        let var = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = var("HOME").ok_or("HOME must be set to an absolute path")?;
        let or = |name: &str, default: &str| var(name).unwrap_or_else(|| home.join(default));
        let paseka_toml =
            paseka_contracts::config::Config::find(None, &env).map_err(|e| e.to_string())?;
        Ok(Self {
            paseka_toml,
            config: or("XDG_CONFIG_HOME", ".config"),
            state: or("XDG_STATE_HOME", ".local/state"),
            cache: or("XDG_CACHE_HOME", ".cache"),
            home,
        })
    }

    /// `$XDG_CONFIG_HOME/paseka/backup.toml`.
    pub fn backup_toml(&self) -> PathBuf {
        self.config.join("paseka/backup.toml")
    }

    /// `$XDG_CONFIG_HOME/paseka/backup.d`, the module manifests.
    pub fn manifest_dir(&self) -> PathBuf {
        self.config.join("paseka/backup.d")
    }

    /// `$XDG_CONFIG_HOME/paseka/backup.env`, the refused format of ADR-0115.
    pub fn backup_env(&self) -> PathBuf {
        self.config.join("paseka/backup.env")
    }

    /// `$HOME/.local/share/paseka-backup`, the default repository's and key's directory.
    pub fn data(&self) -> PathBuf {
        self.home.join(".local/share/paseka-backup")
    }

    /// `$HOME/.config/qb`, qb's directory in the core's manifest.
    pub fn qb(&self) -> PathBuf {
        self.home.join(".config/qb")
    }
}

/// The one stderr line of a failed write to stdout.
pub fn unwritten(e: &std::io::Error) -> String {
    format!("paseka-backup: output: stdout cannot be written: {e}")
}

/// `path` as text for one output line: control characters escaped, other bytes lossy.
pub fn shown(path: &Path) -> String {
    escape_controls(&path.to_string_lossy())
}

/// `text` with its control characters escaped, so it stays on one line.
pub fn escape_controls(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// 32 bytes of `/dev/urandom`.
///
/// # Errors
/// It cannot be opened or read.
pub(crate) fn random_bytes() -> std::io::Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes))?;
    Ok(bytes)
}

/// Writes `contents` into the new file `file`, mode 0600, its directory made 0700; an existing
/// file is an error.
///
/// # Errors
/// The directory or the file cannot be made, written or synced.
pub(crate) fn create_private(file: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut f| {
            f.write_all(contents)?;
            f.sync_all()
        })
}

/// The one line `paseka-backup: <label>: <file> cannot be written: <e>`.
pub(crate) fn unwritable(label: &str, file: &Path, e: &std::io::Error) -> String {
    format!(
        "paseka-backup: {label}: {} cannot be written: {e}",
        shown(file)
    )
}

/// [`create_private`] with its failure as the one line of [`unwritable`] under `label`.
///
/// # Errors
/// That line.
pub(crate) fn write_private(label: &str, file: &Path, contents: &[u8]) -> Result<(), String> {
    create_private(file, contents).map_err(|e| unwritable(label, file, &e))
}
