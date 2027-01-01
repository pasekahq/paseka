//! The assistant's socket (ADR-0194 section 3): `<connectors.run_dir>/assistant.sock`, on which
//! the engine forwards each call of its mail and calendar tools as one C11 `AssistantCall` line
//! and reads one `AssistantReply` line. The runner runs the tool (`connectors::tools`) against a
//! broker of caller `assistant`, whose grant is the registry entry `google` with its stash
//! secrets; it never leaves the runner and its holder. An operation the policy gates waits for
//! the owner's one-time confirmation (section 4).

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use paseka_civil::Zone;
use paseka_contracts::generated::c11::{AssistantCall, AssistantReply};
use paseka_stash::connectors::{Check, Connector};

use super::broker::{self, Entry, Gate, Grant};
use super::policy::Caller;
use super::tools;

/// The socket's file name in `connectors.run_dir`.
pub const SOCKET: &str = "assistant.sock";
/// The registry entry whose grant the assistant calls with.
const ENTRY: &str = "google";
/// Bytes of an `AssistantCall` line, newline included.
const MAX_CALL: u64 = 1024 * 1024;
/// How long the engine may take to write its call line.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The stash names of `entry`'s grant: its client and the grant it writes; none for an entry
/// without OAuth.
pub(crate) fn grant_secrets(entry: &Connector) -> Option<[&'static str; 2]> {
    match &entry.check {
        Check::OAuth(oauth) => Some([entry.secret(), oauth.grant]),
        Check::Header(_) => None,
    }
}

/// The values the stash in `stash` holds of `names`; a missing or unreadable one is left out,
/// which the holder then answers `key_unreadable` with its name.
pub(crate) fn read_secrets(stash: Option<&Path>, names: &[&str]) -> BTreeMap<String, String> {
    let Some(dir) = stash else {
        return BTreeMap::new();
    };
    let store = paseka_stash::Store::new(dir.to_path_buf());
    names
        .iter()
        .filter_map(|name| match store.get(name) {
            Ok(Some(value)) => Some(((*name).to_owned(), value)),
            _ => None,
        })
        .collect()
}

/// Whether `entry`'s grant is known not to be stored: there is no stash, or the one in `stash` was
/// read and does not hold it.
fn grant_absent(entry: &Connector, stash: Option<&Path>) -> bool {
    let (Some(dir), Check::OAuth(oauth)) = (stash, &entry.check) else {
        return true;
    };
    matches!(paseka_stash::Store::new(dir).get(oauth.grant), Ok(None))
}

/// The socket while it listens; dropping it removes the file. Its thread ends with the process.
pub struct Listening {
    path: PathBuf,
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Listens on `run_dir/assistant.sock`, mode 0600, a file left by an earlier runner replaced,
/// and serves each connection on its own thread as caller `assistant` with the grant read from
/// the stash `stash` when it connects, through the holder `holder`, under one gate; a plain date
/// in a call is a day in `zone`.
///
/// # Errors
/// The socket cannot be bound or its mode set; the text names the path.
pub fn listen(
    run_dir: &Path,
    stash: Option<PathBuf>,
    holder: PathBuf,
    zone: Zone,
) -> Result<Listening, String> {
    let path = run_dir.join(SOCKET);
    let failed = |e: io::Error| format!("assistant socket {}: {e}", path.display());
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(failed)?;
    if let Err(e) = fs::set_permissions(&path, Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&path);
        return Err(failed(e));
    }
    let entry = paseka_stash::connectors::find(ENTRY)
        .ok_or_else(|| format!("the registry has no {ENTRY}"))?;
    let (gate, zone) = (Arc::new(Gate::default()), Arc::new(zone));
    thread::Builder::new()
        .name("assistant".into())
        .spawn(move || accept(&listener, entry, stash.as_deref(), &holder, &gate, &zone))
        .map_err(failed)?;
    Ok(Listening { path })
}

/// Accepts connections until the listener fails.
fn accept(
    listener: &UnixListener,
    entry: &'static Connector,
    stash: Option<&Path>,
    holder: &Path,
    gate: &Arc<Gate>,
    zone: &Arc<Zone>,
) {
    for conn in listener.incoming() {
        let Ok(conn) = conn else {
            continue;
        };
        let grant = assistant_grant(entry, stash, holder);
        let absent = grant_absent(entry, stash);
        let (gate, zone) = (Arc::clone(gate), Arc::clone(zone));
        // A thread that cannot start drops the connection, which the engine reads as a failure.
        let _ = thread::Builder::new()
            .name("assistant-call".into())
            .spawn(move || {
                answer(&conn, absent, &zone, |runner| {
                    broker::serve_assistant(runner, grant, &gate);
                });
            });
    }
}

/// Reads the one `AssistantCall` of `conn`, runs its tool against the broker `serve` serves, and
/// writes the one `AssistantReply`; a line out of contract is answered with its `error`, and an
/// `error` says `no_grant` when the owner's grant is `absent`.
pub(super) fn answer(
    conn: &UnixStream,
    absent: bool,
    zone: &Zone,
    serve: impl FnOnce(&UnixStream) + Send,
) {
    let mut reply = match read_call(conn) {
        Ok(call) => tools::run(&call, zone, serve),
        Err(why) => tools::failure(why),
    };
    reply.no_grant = (absent && reply.error.is_some()).then_some(true);
    // The engine reads a closed connection without a line as a failure.
    let _ = write_reply(conn, &reply);
}

/// The call line of `conn`.
fn read_call(conn: &UnixStream) -> Result<AssistantCall, String> {
    conn.set_read_timeout(Some(CALL_TIMEOUT))
        .map_err(|e| format!("the call: {e}"))?;
    let mut line = Vec::new();
    BufReader::new(conn)
        .take(MAX_CALL)
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("the call: {e}"))?;
    let line = line
        .strip_suffix(b"\n")
        .ok_or("the call is not one line of at most 1 MiB")?;
    serde_json::from_slice(line).map_err(|e| format!("the call is out of contract: {e}"))
}

/// Writes `reply` as one line on `conn`.
fn write_reply(conn: &UnixStream, reply: &AssistantReply) -> io::Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    let mut writer = conn;
    writer.write_all(&line)?;
    writer.flush()
}

/// The assistant's grant of `entry` with the secrets the stash holds now.
fn assistant_grant(entry: &'static Connector, stash: Option<&Path>, holder: &Path) -> Grant {
    let names = grant_secrets(entry).unwrap_or_default();
    Grant {
        entry: Entry::Registry(entry),
        caller: Caller::Assistant,
        secrets: read_secrets(stash, &names),
        holder: holder.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use paseka_stash::store::SECRETS_FILE;
    use paseka_stash::{Secret, Store};
    use serde_json::json;

    use super::*;
    use crate::scratch::Scratch;

    /// The reply of the socket in `run_dir` to a listing of events.
    fn listing(run_dir: &Path) -> AssistantReply {
        let conn = UnixStream::connect(run_dir.join(SOCKET)).expect("connect");
        let call = json!({"tool": "calendar_events", "args": {}, "turn": "0:0"});
        writeln!(&conn, "{call}").expect("call");
        let mut reply = String::new();
        BufReader::new(&conn).read_line(&mut reply).expect("reply");
        serde_json::from_str(&reply).expect("a reply line")
    }

    #[test]
    fn a_failed_call_says_no_grant_only_when_the_stash_was_read_and_holds_none() {
        let dir = Scratch::new("no-grant");
        let stash = dir.0.join("stash");
        // No holder starts, so every call fails, with or without a grant.
        let holder = dir.0.join("no-holder");
        let _socket = listen(&dir.0, Some(stash.clone()), holder, Zone::utc()).expect("listen");
        let absent = listing(&dir.0);
        assert!(absent.error.is_some());
        assert_eq!(absent.no_grant, Some(true));

        let store = Store::new(&stash);
        let secret = |name: &str| Secret {
            name: name.to_owned(),
            comment: String::new(),
            value: "synthetic".to_owned(),
        };
        store.put(&secret("GOOGLE_OAUTH_CLIENT"), 1).expect("put");
        assert_eq!(listing(&dir.0).no_grant, Some(true), "a client only");
        store.put(&secret("GOOGLE_OAUTH_TOKEN"), 2).expect("put");
        let stored = listing(&dir.0);
        assert!(stored.error.is_some());
        assert_eq!(stored.no_grant, None);

        fs::write(stash.join(SECRETS_FILE), "not a store").expect("write");
        assert_eq!(listing(&dir.0).no_grant, None, "an unreadable stash");
    }
}
