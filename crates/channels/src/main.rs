//! `paseka-tg`: the owner's Telegram channel (ADR-0032). SIGTERM and SIGINT stop it after the
//! pending work is handed on, the offset is confirmed, the queued engine calls are made, the
//! readers of the turns and the inbox thread stop and the queued messages are sent.
//! `paseka-tg notify` sends one technical notice from stdin or a file (ADR-0097) and exits;
//! `paseka-tg uncertain` tells the owner of the inbox's uncertain events once (ADR-0097 section 5).
//! `paseka-tg getme` checks the token with `getMe` and prints the bot's name, never the token.
//! `paseka-tg connector NAME` runs the live check of one connector of the registry (ADR-0159);
//! `paseka-tg connector-grant NAME` exchanges an OAuth connector's consent code read on stdin into
//! its stored grant.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use paseka_channels::alert::Alerter;
use paseka_channels::bot_api::Client;
use paseka_channels::bot_api::{Sender, Stop, SystemClock};
use paseka_channels::c6;
use paseka_channels::connector::{self, Outcome};
use paseka_channels::notify::{self, MAX_TEXT_BYTES};
use paseka_channels::oauth;
use paseka_channels::tg::{
    AlertSettings, Channel, Inbox, Link, Outbound, SentTexts, Settings, Stash, Transport, load_bot,
    load_stash,
};
use paseka_stash::Store;
use paseka_stash::connectors::{
    self, CONFIG_EXIT, Check, Connector, NOT_CONNECTED_EXIT, UNAVAILABLE_EXIT, UNGRANTED_EXIT,
};
use signal_hook::consts::{SIGINT, SIGTERM};

const USAGE: &str = "usage: paseka-tg [--config PATH] | paseka-tg --version\n       \
                     paseka-tg notify [--config PATH] [--file PATH]\n       \
                     paseka-tg uncertain [--config PATH] --state PATH\n       \
                     paseka-tg getme [--config PATH]\n       \
                     paseka-tg connector NAME [--config PATH]\n       \
                     paseka-tg connector-grant NAME [--config PATH] < {\"code\", \"redirect_uri\"}\n";

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
/// `notify` or `uncertain` refused the config, the text or the state before any message went out.
const EXIT_REFUSED: u8 = 3;
/// Largest input `notify` reads; room for whitespace around a text of `MAX_TEXT_BYTES`.
const MAX_INPUT_BYTES: usize = 2 * MAX_TEXT_BYTES;
/// Largest input `connector-grant` reads.
const MAX_GRANT_INPUT_BYTES: u64 = 16 * 1024;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("notify") => return notify_main(&args[1..]),
        Some("uncertain") => return uncertain_main(&args[1..]),
        Some("getme") => return getme_main(&args[1..]),
        Some("connector") => return connector_main(&args[1..]),
        Some("connector-grant") => return connector_grant_main(&args[1..]),
        _ => {}
    }
    let path = match args.as_slice() {
        [] => None,
        [flag] if flag == "--version" => {
            return match writeln!(
                io::stdout().lock(),
                "paseka-tg {}",
                paseka_contracts::BUILD_VERSION
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(EXIT_FAILURE),
            };
        }
        [flag, path] if flag == "--config" => Some(Path::new(path)),
        _ => return usage(),
    };
    match serve(path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(line) => {
            let _ = writeln!(io::stderr().lock(), "paseka-tg: {line}");
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

/// `paseka-tg notify [--config PATH] [--file PATH]`: the receipt on stdout and exit 0, else one
/// stderr line and `EXIT_REFUSED` before any send or `EXIT_FAILURE` after one may have gone out.
fn notify_main(args: &[OsString]) -> ExitCode {
    let Some([config, file]) = path_flags(args, ["--config", "--file"]) else {
        return usage();
    };
    let (code, line) = match send_notice(config, file) {
        Ok(receipt) => match writeln!(io::stdout().lock(), "{receipt}") {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) => (EXIT_FAILURE, format!("stdout: {e}")),
        },
        Err(failed) => failed,
    };
    let _ = writeln!(io::stderr().lock(), "paseka-tg notify: {line}");
    ExitCode::from(code)
}

/// `paseka-tg uncertain [--config PATH] --state PATH`: one run of the alerter. The receipt on
/// stdout when a notice went out, a stderr line when the inbox could not be read, and exit 0;
/// else one stderr line and `EXIT_REFUSED` before any send or `EXIT_FAILURE` after one.
fn uncertain_main(args: &[OsString]) -> ExitCode {
    let Some([config, Some(state)]) = path_flags(args, ["--config", "--state"]) else {
        return usage();
    };
    let (code, line) = match alert(config, state) {
        Ok((receipt, inbox_error)) => {
            if let Some(error) = inbox_error {
                let _ = writeln!(io::stderr().lock(), "paseka-tg uncertain: {error}");
            }
            match receipt.map_or(Ok(()), |r| writeln!(io::stdout().lock(), "{r}")) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(e) => (EXIT_FAILURE, format!("stdout: {e}")),
            }
        }
        Err(failed) => failed,
    };
    let _ = writeln!(io::stderr().lock(), "paseka-tg uncertain: {line}");
    ExitCode::from(code)
}

/// `paseka-tg getme [--config PATH]`: `@<username>` of the bot, else `id <id>`, on stdout and exit
/// 0; else one stderr line and `EXIT_REFUSED` for an unusable config or `EXIT_FAILURE` for a
/// failed call.
fn getme_main(args: &[OsString]) -> ExitCode {
    let Some([config]) = path_flags(args, ["--config"]) else {
        return usage();
    };
    let (code, line) = match load_bot(config) {
        Err(e) => (EXIT_REFUSED, e.to_string()),
        Ok(bot) => match Client::new(bot).get_me() {
            Err(e) => (EXIT_FAILURE, format!("getMe: {e}")),
            Ok(me) => {
                let name = me
                    .username
                    .map_or_else(|| format!("id {}", me.id), |u| format!("@{u}"));
                match writeln!(io::stdout().lock(), "{name}") {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(e) => (EXIT_FAILURE, format!("stdout: {e}")),
                }
            }
        },
    };
    let _ = writeln!(io::stderr().lock(), "paseka-tg getme: {line}");
    ExitCode::from(code)
}

/// `paseka-tg connector NAME [--config PATH]`: what the check of the connector `NAME` found on
/// stdout, with exit 0 when it passed and `NOT_CONNECTED_EXIT` when the stash lacks its secret;
/// else one stderr line and `CONFIG_EXIT` for an unusable config, `UNAVAILABLE_EXIT` for a
/// service that did not answer usably, `UNGRANTED_EXIT` for a refused OAuth grant or
/// `EXIT_FAILURE` for another failed check.
fn connector_main(args: &[OsString]) -> ExitCode {
    let Some((found, config)) = connector_args(args) else {
        return usage();
    };
    let outcome = open_stash(config).map(|store| connector::check(found, &store));
    connector_exit("paseka-tg connector", outcome)
}

/// `paseka-tg connector-grant NAME [--config PATH]`: exchanges the code of the JSON object
/// `{"code", "redirect_uri"}` on stdin into the stored grant of the OAuth connector `NAME`. The
/// granted services on stdout and exit 0, `EXIT_USAGE` for unreadable input, else the exits of
/// `connector`.
fn connector_grant_main(args: &[OsString]) -> ExitCode {
    let Some((found, config)) = connector_args(args) else {
        return usage();
    };
    let Check::OAuth(oauth) = &found.check else {
        return usage();
    };
    let (code, redirect_uri) = match read_grant_input() {
        Ok(input) => input,
        Err(line) => {
            let _ = writeln!(io::stderr().lock(), "paseka-tg connector-grant: {line}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let outcome =
        open_stash(config).map(|store| oauth::exchange(found, oauth, &store, &code, &redirect_uri));
    connector_exit("paseka-tg connector-grant", outcome)
}

/// The connector named by the first of `args` and the `--config` path of the rest.
fn connector_args(args: &[OsString]) -> Option<(&'static Connector, Option<&Path>)> {
    let (name, rest) = args.split_first()?;
    let found = name.to_str().and_then(connectors::find)?;
    let [config] = path_flags(rest, ["--config"])?;
    Some((found, config))
}

/// The stash of the config at `config`, or why it cannot be used.
fn open_stash(config: Option<&Path>) -> Result<Store, String> {
    match load_stash(config).map(|settings| settings.dir) {
        Err(e) => Err(e.to_string()),
        Ok(None) => Err("no stash directory: set stash.dir, XDG_STATE_HOME or HOME".to_owned()),
        Ok(Some(dir)) => Ok(Store::new(dir)),
    }
}

/// The code and redirect URI of `connector-grant`'s stdin, or why it cannot be read; neither
/// value is in the error.
fn read_grant_input() -> Result<(String, String), String> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_GRANT_INPUT_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("stdin: {e}"))?;
    let input: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "stdin is not the JSON object {\"code\", \"redirect_uri\"}".to_owned())?;
    match (input["code"].as_str(), input["redirect_uri"].as_str()) {
        (Some(code), Some(uri)) if !code.is_empty() && !uri.is_empty() => {
            Ok((code.to_owned(), uri.to_owned()))
        }
        _ => Err("stdin lacks a code or a redirect_uri".to_owned()),
    }
}

/// The exit of a connector subcommand named `name` whose run gave `outcome`, or could not use
/// its config or input for the reason in `Err`: a passing or not-connected line on stdout, else
/// one stderr line.
fn connector_exit(name: &str, outcome: Result<Outcome, String>) -> ExitCode {
    let print = |line: &str, code: ExitCode| match writeln!(io::stdout().lock(), "{line}") {
        Ok(()) => code,
        Err(_) => ExitCode::from(EXIT_FAILURE),
    };
    let (code, line) = match outcome {
        Err(line) => (CONFIG_EXIT, line),
        Ok(Outcome::Failed(line)) => (EXIT_FAILURE, line),
        Ok(Outcome::Unavailable(line)) => (UNAVAILABLE_EXIT, line),
        Ok(Outcome::Ungranted(line)) => (UNGRANTED_EXIT, line),
        Ok(Outcome::Passed(line)) => return print(&line, ExitCode::SUCCESS),
        Ok(Outcome::NotConnected(line)) => {
            return print(&line, ExitCode::from(NOT_CONNECTED_EXIT));
        }
    };
    let _ = writeln!(io::stderr().lock(), "{name}: {line}");
    ExitCode::from(code)
}

/// The receipt line of the notice the run sent, if any, and why the inbox could not be read,
/// if it could not; or the exit code and the line saying why the run failed.
fn alert(
    config: Option<&Path>,
    state: &Path,
) -> Result<(Option<String>, Option<String>), (u8, String)> {
    let refused = |line: String| (EXIT_REFUSED, line);
    let settings = AlertSettings::load(config).map_err(|e| refused(e.to_string()))?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| refused("the clock is before 1970".to_owned()))?
        .as_secs();
    let transport = settings.transport;
    let sender = Sender::new(Client::new(transport.bot), Arc::new(SystemClock));
    let alerter = Alerter::new(
        settings.inbox_socket,
        &sender,
        &transport.owner_ids,
        state.to_owned(),
    )
    .map_err(|e| refused(format!("inbox client: {e}")))?
    .with_language(settings.language);
    match alerter.run(now) {
        Ok(run) => Ok((run.receipt.map(|r| r.to_line()), run.inbox_error)),
        Err(e) if e.is_refusal() => Err(refused(e.to_string())),
        Err(e) => Err((EXIT_FAILURE, e.to_string())),
    }
}

/// The values of the path flags `names`, each given at most once, in any order; `None` for
/// any other argument or a flag without its value.
fn path_flags<'a, const N: usize>(
    args: &'a [OsString],
    names: [&str; N],
) -> Option<[Option<&'a Path>; N]> {
    let mut values = [None; N];
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let slot = names.iter().position(|name| flag.to_str() == Some(*name))?;
        match rest.next() {
            Some(value) if values[slot].is_none() => values[slot] = Some(Path::new(value)),
            _ => return None,
        }
    }
    Some(values)
}

/// The receipt line of the notice read from `file` or stdin, or the exit code and the line
/// saying why it was not sent whole.
fn send_notice(config: Option<&Path>, file: Option<&Path>) -> Result<String, (u8, String)> {
    let refused = |line: String| (EXIT_REFUSED, line);
    let transport = Transport::load(config).map_err(|e| refused(e.to_string()))?;
    let bytes = match file {
        Some(path) => File::open(path)
            .and_then(read_bounded)
            .map_err(|e| refused(format!("{}: {e}", path.display())))?,
        None => read_bounded(io::stdin().lock()).map_err(|e| refused(format!("stdin: {e}")))?,
    };
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(refused(format!(
            "the input is over {MAX_INPUT_BYTES} bytes"
        )));
    }
    let text = String::from_utf8(bytes).map_err(|_| refused("the text is not UTF-8".to_owned()))?;
    let sender = Sender::new(Client::new(transport.bot), Arc::new(SystemClock));
    match notify::notify(&sender, &transport.owner_ids, &text) {
        Ok(receipt) => Ok(receipt.to_line()),
        Err(e) if e.is_refusal() => Err(refused(e.to_string())),
        Err(e) => Err((EXIT_FAILURE, e.to_string())),
    }
}

/// The bytes of `input` up to one past `MAX_INPUT_BYTES`, so an over-long input is seen
/// without reading all of it.
fn read_bounded(input: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn usage() -> ExitCode {
    let _ = io::stderr().write_all(USAGE.as_bytes());
    ExitCode::from(EXIT_USAGE)
}

/// Runs the channel until a signal or a fatal error; the line saying why it failed.
fn serve(path: Option<&Path>) -> Result<(), String> {
    let settings = Settings::load(path).map_err(|e| e.to_string())?;
    let stop = Stop::new();
    stop_on_signals(&stop).map_err(|e| format!("signal handler: {e}"))?;
    let engine = c6::Client::new(
        &settings.engine_socket,
        settings.engine_connect_timeout,
        settings.engine_call_timeout,
    )
    .map_err(|e| format!("engine client: {e}"))?;
    let zone = settings.zone.clone();
    let owner_ids = settings.owner_ids.clone();
    let echo_transcripts = settings.stt_echo_transcripts;
    let language = settings.language;
    let stash = Stash::new(settings.stash.clone(), settings.install_language);
    let texts = SentTexts::new();
    let channel = Channel::start(settings, stop, Box::new(texts.clone()))
        .map_err(|e| format!("getMe: {e}"))?;
    let sender = Arc::new(Sender::new(channel.client().clone(), Arc::new(SystemClock)));
    let outbound = Outbound::start(sender, texts).map_err(|e| format!("outbound thread: {e}"))?;
    let inbox = Inbox::start(engine.clone(), outbound.outbox(), &owner_ids)
        .map_err(|e| format!("inbox thread: {e}"))?;
    let mut link = Link::start(engine, outbound.outbox(), zone, language, echo_transcripts)
        .map_err(|e| format!("engine thread: {e}"))?
        .with_stash(stash);
    let mut out = io::stdout().lock();
    writeln!(out, "paseka-tg ready")
        .and_then(|()| out.flush())
        .map_err(|e| format!("stdout: {e}"))?;
    drop(out);
    let result = channel.run(&mut link);
    let counts = link.counts();
    let linked = link.finish();
    let held = inbox.finish();
    let finished = outbound.finish();
    let _ = writeln!(
        io::stderr().lock(),
        "paseka-tg: dispatched {} turns, {} commands, {} notices",
        counts.turns,
        counts.commands,
        counts.notices
    );
    result.map_err(|e| e.to_string())?;
    linked.map_err(|e| format!("engine thread: {e}"))?;
    held.map_err(|e| format!("inbox thread: {e}"))?;
    finished.map_err(|e| e.to_string())
}

/// Makes SIGTERM and SIGINT request `stop`: the handler writes to a socket pair whose reader
/// thread sleeps in `read`. A repeated signal requests the same stop again.
fn stop_on_signals(stop: &Stop) -> io::Result<()> {
    let (mut reader, writer) = UnixStream::pair()?;
    signal_hook::low_level::pipe::register(SIGTERM, writer.try_clone()?)?;
    signal_hook::low_level::pipe::register(SIGINT, writer)?;
    let stop = stop.clone();
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut byte = [0; 1];
            loop {
                match reader.read(&mut byte) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Ok(0) | Err(_) => return,
                    Ok(_) => stop.request(),
                }
            }
        })?;
    Ok(())
}
