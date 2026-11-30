//! `/bug`, `/feedback` and `/insights` (ADR-0127, ADR-0134): `paseka-tg` answers them by running
//! `paseka-feedback` from its own directory, never from `PATH`, on a thread of their own so a
//! draft never holds up the updates. The model takes no part: no turn starts, and the hash the
//! owner sends back is what `paseka-feedback approve` checks against the bytes it showed.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

use super::outbound::Outbox;
use crate::ingress::FeedbackRequest;

/// Longest reply text, under Telegram's 4,096 characters of a message.
const REPLY_CHARS: usize = 3800;

/// The `paseka-feedback` beside this binary.
fn binary() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("paseka-feedback"))
}

/// Runs `paseka-feedback` with `args`: its stdout on success, else its stderr's line.
fn run(args: &[&str]) -> Result<String, String> {
    let bin = binary().ok_or("paseka-feedback: own executable path unknown")?;
    let out = Command::new(&bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", bin.display()))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(text(&out.stderr))
    }
}

fn cut(text: &str) -> String {
    if text.chars().count() <= REPLY_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(REPLY_CHARS).collect();
    out.push('…');
    out
}

/// The reply of `request`, sent to `chat_id` in reply to `message_id`.
fn answer(outbox: &Outbox, chat_id: i64, message_id: i64, request: &FeedbackRequest) {
    let reply = |text: String| {
        if let Err(e) = outbox.plain(chat_id, Some(message_id), cut(&text), None) {
            eprintln!("paseka-tg: feedback reply to chat {chat_id} dropped: {e}");
        }
    };
    let failed = |e: String| format!("paseka-feedback: {e}");
    match request {
        FeedbackRequest::Bug(words) => {
            let mut args = vec!["mark", "--kind", "bug"];
            if let Some(w) = words {
                args.extend(["--comment", w.as_str()]);
            }
            let drafted = run(&args).and_then(|_| run(&["draft", "latest"]));
            reply(drafted.unwrap_or_else(failed));
        }
        FeedbackRequest::Digest => reply(run(&["digest"]).unwrap_or_else(failed)),
        FeedbackRequest::Insights(days) => {
            let days = days.unwrap_or(7).to_string();
            reply(run(&["insights", &days]).unwrap_or_else(failed));
        }
        FeedbackRequest::No(hash) => reply(run(&["reject", hash]).unwrap_or_else(failed)),
        FeedbackRequest::Send(hash) => {
            let exported = run(&["approve", hash]).and_then(|_| run(&["export", hash]));
            match exported {
                Ok(out) => {
                    let mut lines = out.lines();
                    let path = lines.next().unwrap_or_default().to_owned();
                    let rest: Vec<&str> = lines.collect();
                    reply(rest.join("\n"));
                    if !path.is_empty()
                        && let Err(e) = outbox.deliver(chat_id, None, format!("MEDIA:{path}"), true)
                    {
                        eprintln!("paseka-tg: feedback file to chat {chat_id} dropped: {e}");
                    }
                }
                Err(e) => reply(failed(e)),
            }
        }
        FeedbackRequest::Reaction { emoji, at_ms } => {
            let at = at_ms.to_string();
            if let Err(e) = run(&["mark", "--reaction", emoji, "--at", &at]) {
                eprintln!("paseka-tg: reaction mark dropped: {e}");
            }
        }
        FeedbackRequest::Usage => reply(
            "/feedback: the pending statistics; /feedback send <hash>; /feedback no <hash>; \
             /bug [what went wrong]; /insights [days]"
                .to_owned(),
        ),
    }
}

/// Answers `request` on a thread of its own.
pub(super) fn spawn(outbox: &Outbox, chat_id: i64, message_id: i64, request: FeedbackRequest) {
    let outbox = outbox.clone();
    let spawned = thread::Builder::new()
        .name("feedback".to_owned())
        .spawn(move || answer(&outbox, chat_id, message_id, &request));
    if let Err(e) = spawned {
        eprintln!("paseka-tg: feedback thread: {e}");
    }
}
