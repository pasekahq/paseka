//! The HTTP/1.1 response parser of `paseka-https` (`parse`) over arbitrary bytes, a whole reply
//! from a remote server: never a panic and no allocation beyond the input (libFuzzer's
//! `-malloc_limit_mb` catches one taken from a chunk size or `Content-Length`). A body is never
//! longer than what follows the head, and with a `Content-Length` it is exactly that many bytes
//! (a shorter reply is an error).
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(reply) = paseka_https::parse(data) else { return };
    let end = data.windows(4).position(|w| w == b"\r\n\r\n").expect("a head ends") + 4;
    let rest = &data[end..];
    let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
    let fields = || head.split("\r\n").skip(1).filter_map(|l| l.split_once(':'));
    if fields().any(|(k, v)| k.trim() == "transfer-encoding" && v.contains("chunked")) {
        assert!(reply.body.len() <= rest.len(), "a body of {} from {} bytes", reply.body.len(), rest.len());
        return;
    }
    // Of several lengths the last one counts; one that is no number is none.
    let length = fields().filter(|(k, _)| k.trim() == "content-length").last();
    let length = length.and_then(|(_, v)| v.trim().parse().ok()).unwrap_or(rest.len());
    assert_eq!(Some(&reply.body[..]), rest.get(..length), "a body of {length} bytes read as it came");
});
