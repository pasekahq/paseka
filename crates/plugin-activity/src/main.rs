//! `paseka-plugin-activity`: the activity plugin's program (C12). Reads one `Request` line on
//! stdin and writes one `Response` line on stdout; `--version` prints the build identity.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use paseka_contracts::generated::c12::{
    Call, CallResult, CallType, Refusal, RefusalCode, Request, Response, ResponseType,
};
use paseka_plugin_activity::Relay;
use serde_json::{Map, Value};

/// The host on this program's stdin and stdout: a `Call` line out, its `CallResult` line in.
struct Stdio<R> {
    input: R,
}

impl<R: BufRead> Relay for Stdio<R> {
    fn call(&mut self, tool: &str, args: Map<String, Value>) -> Result<Value, Refusal> {
        let lost = |message: String| Refusal {
            code: RefusalCode::Internal,
            message,
        };
        let call = Call {
            r#type: CallType::Call,
            tool: tool.to_owned(),
            args,
        };
        let mut bytes = serde_json::to_vec(&call).map_err(|e| lost(format!("encode: {e}")))?;
        bytes.push(b'\n');
        let mut out = io::stdout().lock();
        out.write_all(&bytes)
            .and_then(|()| out.flush())
            .map_err(|e| lost(format!("the host stopped reading: {e}")))?;
        drop(out);
        let mut line = String::new();
        match self.input.read_line(&mut line) {
            Ok(0) => {
                return Err(lost(
                    "the host closed stdin before the call's result".into(),
                ));
            }
            Ok(_) => {}
            Err(e) => return Err(lost(format!("stdin: {e}"))),
        }
        let answer: CallResult =
            serde_json::from_str(&line).map_err(|e| lost(format!("not a C12 result: {e}")))?;
        if answer.ok {
            Ok(answer.result.unwrap_or(Value::Null))
        } else {
            Err(answer.refusal.unwrap_or_else(|| Refusal {
                code: RefusalCode::Internal,
                message: format!("{tool} failed without a reason"),
            }))
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--version") {
        let line = format!(
            "paseka-plugin-activity {}\n",
            paseka_contracts::BUILD_VERSION
        );
        return match io::stdout().lock().write_all(line.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(1),
        };
    }
    let mut relay = Stdio {
        input: io::stdin().lock(),
    };
    let mut line = String::new();
    if relay.input.read_line(&mut line).is_err() {
        return ExitCode::from(1);
    }
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(request) => paseka_plugin_activity::handle_with(&request, &mut relay),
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
