//! The engine's C6 `draft_bug_report` (ADR-0133): one `POST /v1/draft_bug_report` over the
//! engine's Unix socket `engine.c6_socket`, on this host only. The engine drafts the story with
//! one tool-less request and hands back the window it read and the names for the guard.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use paseka_contracts::generated::c6::{
    DraftBugReport, DraftBugReportRequest, DraftBugReportRequestLanguage,
};

use crate::config::{Language, Settings};

/// Longest wait for the drafter: two attempts of two minutes and some slack.
const TIMEOUT: Duration = Duration::from_secs(270);
/// Largest answer read.
const MAX_ANSWER: u64 = 1 << 20;

/// Asks the engine at `socket` for the story of journal session `session` with the owner's
/// `words`.
pub fn draft(
    socket: &Path,
    session: u64,
    words: &str,
    settings: &Settings,
) -> Result<DraftBugReport, String> {
    let request = DraftBugReportRequest {
        session,
        description: crate::cut(words, 2000),
        window: Some(settings.bug_window),
        route: Some(settings.bug_route.clone()),
        language: Some(match settings.language {
            Language::Ru => DraftBugReportRequestLanguage::Ru,
            Language::En => DraftBugReportRequestLanguage::En,
        }),
    };
    let body = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    let failed = |e: std::io::Error| format!("{}: {e}", socket.display());
    let mut stream = UnixStream::connect(socket).map_err(failed)?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(failed)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(failed)?;
    let head = format!(
        "POST /v1/draft_bug_report HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(failed)?;
    stream.write_all(&body).map_err(failed)?;
    let mut answer = Vec::new();
    stream
        .take(MAX_ANSWER)
        .read_to_end(&mut answer)
        .map_err(failed)?;
    let split = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("the engine's answer has no head")?;
    let head = String::from_utf8_lossy(&answer[..split]);
    let status = head.split_whitespace().nth(1).unwrap_or("");
    let body = &answer[split + 4..];
    if status != "200" {
        return Err(format!(
            "the engine answered {status}: {}",
            crate::cut(&String::from_utf8_lossy(body), 200)
        ));
    }
    serde_json::from_slice(body).map_err(|e| format!("the engine's answer: {e}"))
}
