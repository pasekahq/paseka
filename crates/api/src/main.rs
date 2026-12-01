//! `paseka-api`: `serve [--config PATH]` serves the dashboard and its API on `api.listen`;
//! `login [--config PATH]` prints a one-time login link valid ten minutes (ADR-0130);
//! `--version` prints the version.
//!
//! Exit status: 2 for a refused command line or config, 1 when the address cannot be bound or
//! the login cannot be written.

use std::io::Write as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use paseka_api::config::Settings;
use paseka_api::server::Server;
use paseka_api::session::{self, Store};
use paseka_contracts::config::Config;

const USAGE: &str = "usage: paseka-api serve [--config PATH] | paseka-api login [--config PATH] | paseka-api --version";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, flag) = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => {
            let _ = std::io::stdout()
                .lock()
                .write_all(format!("paseka-api {}\n", paseka_contracts::BUILD_VERSION).as_bytes());
            return ExitCode::SUCCESS;
        }
        [command @ ("serve" | "login")] => (*command, None),
        [command @ ("serve" | "login"), "--config", path] => (*command, Some(PathBuf::from(path))),
        _ => {
            eprintln!("paseka-api: {USAGE}");
            return ExitCode::from(2);
        }
    };
    let env = |name: &str| std::env::var(name).ok();
    let settings = match Config::read(flag.as_deref())
        .map_err(|e| e.to_string())
        .and_then(|config| Settings::from_config(&config, &env))
    {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("paseka-api: {e}");
            return ExitCode::from(2);
        }
    };
    if command == "login" {
        return login(&settings);
    }
    let listener = match TcpListener::bind(settings.listen) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("paseka-api: bind {}: {e}", settings.listen);
            return ExitCode::FAILURE;
        }
    };
    let mut settings = settings;
    if let Ok(bound) = listener.local_addr() {
        // A port 0 of `api.listen` is the port bound; the default `api.url` follows it.
        if settings.url == format!("http://{}", settings.listen) {
            settings.url = format!("http://{bound}");
        }
        settings.listen = bound;
    }
    eprintln!("paseka-api: ready: {}", settings.listen);
    let server = Arc::new(Server::new(settings));
    server.warm();
    server.serve(&listener);
    ExitCode::FAILURE
}

/// Writes a login file and prints its link; the token is in the fragment, which no browser sends.
fn login(settings: &Settings) -> ExitCode {
    match Store::new(&settings.state).issue_login(session::now()) {
        Ok(token) => {
            let _ = std::io::stdout()
                .lock()
                .write_all(format!("{}/#/login/{token}\n", settings.url).as_bytes());
            eprintln!("paseka-api: the link works once, within ten minutes");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("paseka-api: login: {e}");
            ExitCode::FAILURE
        }
    }
}
