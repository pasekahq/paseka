//! The HTTP/1.1 head of this crate's Unix-socket wire, parsed the same way by the C1 server
//! (`serve`) and the C6 client (`c6`). Errors are the diagnostic texts only; each caller wraps
//! them in its own error type.

/// Offset of the `\r\n\r\n` that ends the head in `buf`, if it has arrived.
pub(crate) fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// The `Content-Length` of the header lines; `Transfer-Encoding` is refused, and so is a
/// header with a malformed name or a CR or LF in its value.
pub(crate) fn content_length<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> Result<usize, &'static str> {
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("malformed header")?;
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_graphic())
            || value.contains(['\r', '\n'])
        {
            return Err("malformed header");
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("Transfer-Encoding is refused");
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err("malformed Content-Length");
            }
            // All digits, so a parse failure is an overflow: far over the body limit.
            length = Some(value.parse::<usize>().unwrap_or(usize::MAX));
        }
    }
    length.ok_or("Content-Length is required")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(head: &str) -> Result<usize, &'static str> {
        content_length(head.split("\r\n"))
    }

    #[test]
    fn finds_the_end_of_the_head() {
        assert_eq!(head_end(b"POST / HTTP/1.1\r\n\r\n{}"), Some(15));
        assert_eq!(head_end(b"POST / HTTP/1.1\r\n"), None);
    }

    #[test]
    fn reads_one_content_length() {
        assert_eq!(length("Host: x\r\ncontent-length:  12\t"), Ok(12));
        assert_eq!(
            length("Content-Length: 99999999999999999999999"),
            Ok(usize::MAX)
        );
        assert_eq!(length("Host: x"), Err("Content-Length is required"));
        assert_eq!(
            length("Content-Length: 1\r\nContent-Length: 1"),
            Err("malformed Content-Length")
        );
        assert_eq!(
            length("Content-Length: -1"),
            Err("malformed Content-Length")
        );
        assert_eq!(
            length("Transfer-Encoding: chunked\r\nContent-Length: 1"),
            Err("Transfer-Encoding is refused")
        );
        assert_eq!(length("no colon"), Err("malformed header"));
        assert_eq!(length("Bad Name: 1"), Err("malformed header"));
        assert_eq!(
            length("X: a\rb\r\nContent-Length: 1"),
            Err("malformed header")
        );
    }
}
