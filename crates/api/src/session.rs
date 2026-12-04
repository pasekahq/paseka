//! One-time login links and sessions (ADR-0130 section 3): files named by the sha256 of their
//! token under the state directory, each holding its expiry in Unix seconds.

use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest as _, Sha256};

/// Seconds a login link lives.
pub const LOGIN_SECONDS: u64 = 10 * 60;
/// Seconds a session lives.
pub const SESSION_SECONDS: u64 = 30 * 24 * 60 * 60;
/// The name of the session cookie.
pub const COOKIE: &str = "paseka_session";

/// The login and session files of one state directory.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

/// Why a login token gives no session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Never issued, or already used.
    Unknown,
    /// Issued, but its ten minutes are over.
    Expired,
}

impl Store {
    /// The store under `dir`.
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    fn logins(&self) -> PathBuf {
        self.dir.join("logins")
    }

    fn sessions(&self) -> PathBuf {
        self.dir.join("sessions")
    }

    /// Writes a new login file valid from `now` and returns its token.
    ///
    /// # Errors
    /// The file or the random source that failed.
    pub fn issue_login(&self, now: u64) -> Result<String, String> {
        sweep(&self.logins(), now);
        issue(&self.logins(), now + LOGIN_SECONDS)
    }

    /// Spends the login `token` at `now`: removes its file, then makes a session and returns its
    /// token. A token works once.
    ///
    /// # Errors
    /// [`Refused`] for an unknown, used or expired token; a write failure is refused as
    /// unknown, after its line on stderr.
    pub fn redeem(&self, token: &str, now: u64) -> Result<String, Refused> {
        if !well_formed(token) {
            return Err(Refused::Unknown);
        }
        let path = self.logins().join(digest(token));
        let expiry = read_expiry(&path);
        // Only the request whose removal succeeds spends the token.
        if fs::remove_file(&path).is_err() {
            return Err(Refused::Unknown);
        }
        match expiry {
            Some(expiry) if now < expiry => {}
            Some(_) => return Err(Refused::Expired),
            None => return Err(Refused::Unknown),
        }
        sweep(&self.sessions(), now);
        issue(&self.sessions(), now + SESSION_SECONDS).map_err(|e| {
            eprintln!("paseka-api: session not written: {e}");
            Refused::Unknown
        })
    }

    /// Whether `token` is a live session at `now`.
    pub fn valid(&self, token: &str, now: u64) -> bool {
        well_formed(token)
            && read_expiry(&self.sessions().join(digest(token))).is_some_and(|e| now < e)
    }

    /// Ends the session `token`.
    pub fn end(&self, token: &str) {
        if well_formed(token) {
            let _ = fs::remove_file(self.sessions().join(digest(token)));
        }
    }
}

/// The current Unix time in seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// An opaque id of the session `token` for another process: the SHA-256 of the token, which
/// names its file here and cannot be turned back into it.
pub fn id(token: &str) -> String {
    digest(token)
}

/// The session token of a `Cookie` header, if any.
pub fn cookie_token(header: Option<&str>) -> Option<&str> {
    header?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.trim())
}

/// 64 hex digits.
fn well_formed(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(text, "{b:02x}");
    }
    text
}

fn digest(token: &str) -> String {
    hex(&Sha256::digest(token.to_ascii_lowercase().as_bytes()))
}

/// A new token of 32 random bytes, its file in `dir` holding `expiry`.
fn issue(dir: &Path, expiry: u64) -> Result<String, String> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    let token = hex(&bytes);
    let path = dir.join(digest(&token));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(format!("{expiry}\n").as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(token)
}

fn read_expiry(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Removes the files of `dir` whose expiry is past at `now`.
fn sweep(dir: &Path, now: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if read_expiry(&path).is_none_or(|e| e <= now) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paseka-api-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_login_works_once_and_not_after_ten_minutes() {
        let dir = scratch("session-unit");
        let store = Store::new(&dir);
        let token = store.issue_login(1000).unwrap();
        assert_eq!(token.len(), 64);
        let session = store.redeem(&token, 1001).unwrap();
        assert!(store.valid(&session, 1002));
        assert_eq!(store.redeem(&token, 1002), Err(Refused::Unknown));
        let late = store.issue_login(2000).unwrap();
        assert_eq!(
            store.redeem(&late, 2000 + LOGIN_SECONDS),
            Err(Refused::Expired)
        );
        assert!(!store.valid(&session, 1000 + SESSION_SECONDS + 1));
        store.end(&session);
        assert!(!store.valid(&session, 1002));
        assert_eq!(store.redeem("../x", 1), Err(Refused::Unknown));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookies() {
        let t = "a".repeat(64);
        let header = format!("theme=x; {COOKIE}={t}; other=1");
        assert_eq!(cookie_token(Some(&header)), Some(t.as_str()));
        assert_eq!(cookie_token(Some("theme=x")), None);
        assert_eq!(cookie_token(None), None);
    }
}
