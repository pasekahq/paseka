//! `paseka-plugin-nutrition`: the nutrition plugin's program (C12). Reads one `Request` line on
//! stdin and writes one `Response` line on stdout; `--version` prints the build identity.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use paseka_contracts::generated::c12::{Refusal, RefusalCode, Request, Response, ResponseType};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--version") {
        let line = format!(
            "paseka-plugin-nutrition {}\n",
            paseka_contracts::BUILD_VERSION
        );
        return match io::stdout().lock().write_all(line.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(1),
        };
    }
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() {
        return ExitCode::from(1);
    }
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(request) => paseka_plugin_nutrition::handle(&request),
        Err(e) => Response {
            r#type: ResponseType::Response,
            ok: false,
            result: None,
            refusal: Some(Refusal {
                code: RefusalCode::Invalid,
                message: format!("not a C12 request: {e}"),
            }),
            events: None,
        },
    };
    let Ok(mut bytes) = serde_json::to_vec(&response) else {
        return ExitCode::from(1);
    };
    bytes.push(b'\n');
    let mut out = io::stdout().lock();
    match out.write_all(&bytes).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(1),
    }
}
