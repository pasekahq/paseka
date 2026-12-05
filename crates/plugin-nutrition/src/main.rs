//! `paseka-plugin-nutrition`: the nutrition plugin's program (C12). Reads one `Request` line on
//! stdin, writes a `Call` line on stdout for each host tool a tool calls and reads the host's
//! `CallResult` line on stdin, then writes one `Response` line; `--version` prints the build
//! identity.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use paseka_contracts::generated::c12::{
    Call, CallResult, CallType, Refusal, RefusalCode, Request, Response, ResponseType,
};
use paseka_plugin_nutrition::tools::{Fail, internal};
use serde_json::Value;

/// One `Call` of `tool` with `args` on `out`, answered by the host's `CallResult` on `input`.
fn exchange(
    input: &mut impl BufRead,
    out: &mut impl Write,
    tool: &str,
    args: Value,
) -> Result<Value, Fail> {
    let Value::Object(args) = args else {
        return Err(internal(format!(
            "{tool}: a call's arguments are an object"
        )));
    };
    let call = Call {
        r#type: CallType::Call,
        tool: tool.to_owned(),
        args,
    };
    let mut line = serde_json::to_vec(&call).map_err(|e| internal(format!("{tool}: {e}")))?;
    line.push(b'\n');
    out.write_all(&line)
        .and_then(|()| out.flush())
        .map_err(|e| internal(format!("{tool}: the call was not written: {e}")))?;
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|e| internal(format!("{tool}: the host's answer was not read: {e}")))?;
    let result: CallResult = serde_json::from_str(&answer).map_err(|e| {
        internal(format!(
            "{tool}: the host's answer is not a CallResult: {e}"
        ))
    })?;
    if result.ok {
        return result
            .result
            .ok_or_else(|| internal(format!("{tool}: the host answered no result")));
    }
    let refusal = result
        .refusal
        .ok_or_else(|| internal(format!("{tool}: the host refused without a reason")))?;
    Err(Fail {
        code: refusal.code,
        message: refusal.message,
    })
}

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
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut line = String::new();
    if input.read_line(&mut line).is_err() {
        return ExitCode::from(1);
    }
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(request) => paseka_plugin_nutrition::handle(&request, &mut |tool, args| {
            exchange(&mut input, &mut out, tool, args)
        }),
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
    match out.write_all(&bytes).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(1),
    }
}
