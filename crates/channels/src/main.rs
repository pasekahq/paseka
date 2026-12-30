//! `paseka-tg`: the owner's Telegram channel (ADR-0032). SIGTERM and SIGINT stop it after the
//! pending work is handed on, the offset is confirmed, the queued engine calls are made, the
//! readers of the turns and the inbox thread stop and the queued messages are sent.
//! `paseka-tg notify` sends one technical notice from stdin or a file (ADR-0097) and exits;
//! `paseka-tg uncertain` tells the owner of the inbox's uncertain events once (ADR-0097 section 5).
//! `paseka-tg getme` checks the token with `getMe` and prints the bot's name, never the token.
//! `paseka-tg connector NAME` runs the live check of one connector of the registry (ADR-0159);
//! `paseka-tg connector-grant NAME` exchanges an OAuth connector's consent code read on stdin into
//! its stored grant; `paseka-tg connector-check` runs the header check of a connector that a
//! plugin's package declares, read on stdin (ADR-0177 section 5).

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
    self, CONFIG_EXIT, Check, HeaderCall, NOT_CONNECTED_EXIT, UNAVAILABLE_EXIT, UNGRANTED_EXIT,
};
use signal_hook::consts::{SIGINT, SIGTERM};

const USAGE: &str = "usage: paseka-tg [--config PATH] | paseka-tg --version\n       \
                     paseka-tg notify [--config PATH] [--file PATH]\n       \
                     paseka-tg uncertain [--config PATH] --state PATH\n       \
                     paseka-tg getme [--config PATH]\n       \
                     paseka-tg connector NAME [--config PATH]\n       \
                     paseka-tg connector-grant NAME [--config PATH] < REDIRECT_URI LF CODE\n       \
                     paseka-tg connector-check [--config PATH] < CALL_JSON\n";

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
/// `notify` or `uncertain` refused the config, the text or the state before any message went out.
const EXIT_REFUSED: u8 = 3;
/// Largest input `notify` reads; room for whitespace around a text of `MAX_TEXT_BYTES`.
const MAX_INPUT_BYTES: usize = 2 * MAX_TEXT_BYTES;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("notify") => return notify_main(&args[1..]),
        Some("uncertain") => return uncertain_main(&args[1..]),
        Some("getme") => return getme_main(&args[1..]),
        Some("connector") => return connector_main(&args[1..], false),
        Some("connector-grant") => return connector_main(&args[1..], true),
        Some("connector-check") => return connector_check_main(&args[1..]),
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
/// `EXIT_FAILURE` for another failed check. With `grant`, `paseka-tg connector-grant`: the
/// exchange of the consent on stdin, the redirect URI, a line feed and the code, into the stored
/// grant of the OAuth connector `NAME`, with the same outputs.
fn connector_main(args: &[OsString], grant: bool) -> ExitCode {
    let Some((name, rest)) = args.split_first() else {
        return usage();
    };
    let (Some(found), Some([config])) = (
        name.to_str().and_then(connectors::find),
        path_flags(rest, ["--config"]),
    ) else {
        return usage();
    };
    let consent = match (grant, &found.check) {
        (false, _) => None,
        (true, Check::OAuth(flow)) => match read_consent() {
            Some(consent) => Some((flow, consent)),
            None => return usage(),
        },
        (true, Check::Header(_)) => return usage(),
    };
    let outcome = stash_store(config).map(|store| match &consent {
        Some((flow, (uri, code))) => oauth::token(found, flow, &store, Some((uri, code))),
        None => connector::check(found, &store),
    });
    let sub = if grant {
        "connector-grant"
    } else {
        "connector"
    };
    report(sub, outcome)
}

/// `paseka-tg connector-check [--config PATH]`: the header check of a connector that a plugin's
/// package declares, its `HeaderCall` as JSON on stdin, with the outputs of `connector`.
fn connector_check_main(args: &[OsString]) -> ExitCode {
    let Some([config]) = path_flags(args, ["--config"]) else {
        return usage();
    };
    let call = read_bounded(io::stdin().lock())
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| HeaderCall::parse(&text));
    let Some(call) = call else {
        return usage();
    };
    let outcome = stash_store(config).map(|store| connector::check_call(&call, &store));
    report("connector-check", outcome)
}

/// The stash of `config`, else the line saying why its settings cannot be used.
fn stash_store(config: Option<&Path>) -> Result<Store, String> {
    match load_stash(config).map(|settings| settings.dir) {
        Err(e) => Err(e.to_string()),
        Ok(None) => Err("no stash directory: set stash.dir, XDG_STATE_HOME or HOME".to_owned()),
        Ok(Some(dir)) => Ok(Store::new(dir)),
    }
}

/// Prints the `outcome` of the subcommand `sub`, or the line of an unusable config, and gives its
/// exit code, as [`connector_main`] says.
fn report(sub: &str, outcome: Result<Outcome, String>) -> ExitCode {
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
    let _ = writeln!(io::stderr().lock(), "paseka-tg {sub}: {line}");
    ExitCode::from(code)
}

/// The redirect URI and the code of `connector-grant`'s stdin: the URI, a line feed and the code;
/// none for other input.
fn read_consent() -> Option<(String, String)> {
    let bytes = read_bounded(io::stdin().lock()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let (uri, code) = text.trim_end().split_once('\n')?;
    (!uri.is_empty() && !code.is_empty() && text.len() <= MAX_INPUT_BYTES)
        .then(|| (uri.to_owned(), code.to_owned()))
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
