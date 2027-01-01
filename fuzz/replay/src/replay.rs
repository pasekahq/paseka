//! The replay of `replay_helper`; its tests run with `cargo test` in `fuzz/replay`.
use std::io::{BufRead, Result, Write};

/// Writes the first line of `bytes`, the ready line, then the next answer of `bytes` after each
/// line of `requests`, until either ends. An answer that came before its request would name no call
/// in flight, and the daemon would end the pipe.
pub fn replay(bytes: &[u8], mut requests: impl BufRead, mut out: impl Write) -> Result<()> {
    let (ready, mut rest) = bytes.split_at(line_end(bytes));
    out.write_all(ready)?;
    out.flush()?;
    let mut request = Vec::new();
    while !rest.is_empty() && requests.read_until(b'\n', &mut request)? > 0 {
        let (answer, after) = rest.split_at(answer_end(rest));
        out.write_all(answer)?;
        out.flush()?;
        rest = after;
        request.clear();
    }
    Ok(())
}

/// Where the first line of `bytes` ends, its newline included.
fn line_end(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| i + 1)
}

/// Where the answer at the start of `bytes` ends: its header line and the vectors the header
/// announces, four bytes a number.
fn answer_end(bytes: &[u8]) -> usize {
    let (header, vectors) = bytes.split_at(line_end(bytes));
    let numbers = number(header, b"\"count\"").saturating_mul(number(header, b"\"dim\""));
    header.len() + numbers.saturating_mul(4).min(vectors.len())
}

/// The number after the last `key` in `header`, 0 without one: of two equal keys the daemon takes the
/// last.
fn number(header: &[u8], key: &[u8]) -> usize {
    let Some(at) = header.windows(key.len()).rposition(|w| w == key) else {
        return 0;
    };
    let after = header[at + key.len()..].trim_ascii_start();
    let digits = after
        .strip_prefix(b":")
        .unwrap_or_default()
        .trim_ascii_start()
        .iter();
    digits
        .take_while(|b| b.is_ascii_digit())
        .fold(0, |n: usize, b| {
            n.saturating_mul(10).saturating_add(usize::from(b - b'0'))
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{BufReader, Read};

    use super::*;

    /// The two ends of the replay helper: every read is one request, and `sent` holds how many bytes
    /// were out when it was asked for.
    struct Ends<'a> {
        requests: std::slice::Iter<'a, &'a str>,
        out: &'a RefCell<Vec<u8>>,
        sent: &'a RefCell<Vec<usize>>,
    }

    impl Read for Ends<'_> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.sent.borrow_mut().push(self.out.borrow().len());
            self.requests.next().map_or(Ok(0), |line| {
                buf[..line.len()].copy_from_slice(line.as_bytes());
                Ok(line.len())
            })
        }
    }

    struct Out<'a>(&'a RefCell<Vec<u8>>);

    impl Write for Out<'_> {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// What the replay of `bytes` wrote for `requests`, and how much of it before each of them.
    fn replayed(bytes: &[u8], requests: &[&str]) -> (Vec<u8>, Vec<usize>) {
        let (out, sent) = (RefCell::default(), RefCell::default());
        let ends = Ends {
            requests: requests.iter(),
            out: &out,
            sent: &sent,
        };
        replay(bytes, BufReader::new(ends), Out(&out)).unwrap();
        (out.into_inner(), sent.into_inner())
    }

    /// An answer before its request names no call in flight and ends the pipe of a helper with lanes,
    /// so the fuzz target would hardly reach the answers of the second lane (issue 1298).
    #[test]
    fn the_fuzz_replay_sends_each_answer_after_its_request() {
        let ready = b"{\"dim\": 2, \"lanes\": 2}\n".to_vec();
        // The vectors hold a newline, as any bytes may.
        let query = [
            &b"{\"count\": 1, \"dim\": 2, \"id\": 1}\n"[..],
            b"\n234567\n",
        ]
        .concat();
        let passages = [
            &b"{\"count\":2,\"dim\":2,\"id\":2}\n"[..],
            b"0123456789abcdef",
        ]
        .concat();
        let refusal = b"{\"id\": 3, \"error\": \"no\"}\n".to_vec();
        let bytes = [&ready[..], &query, &passages, &refusal].concat();
        let ends: Vec<usize> = [&ready, &query, &passages]
            .iter()
            .scan(0, |end, part| {
                *end += part.len();
                Some(*end)
            })
            .collect();
        let asked = ["{\"id\":1}\n", "{\"id\":2}\n", "{\"id\":3}\n", "more\n"];
        assert_eq!(replayed(&bytes, &asked), (bytes.clone(), ends.clone()));
        // Without a request nothing but the ready line goes out.
        assert_eq!(replayed(&bytes, &[]), (ready.clone(), vec![ready.len()]));

        // Of two equal keys the last counts: the four bytes after the header go out with it.
        let twice = b"r\n{\"count\": 0, \"count\": 1, \"dim\": 1}\nabcd{}\n";
        assert_eq!(replayed(twice, &asked).1, [2, twice.len() - 3]);

        // Whatever the headers say, every byte goes out and no more.
        for odd in [
            &b""[..],
            b"no newline",
            b"\n\n\n",
            b"r\n{\"count\": 99999999999999999999999, \"dim\": 9}\nab",
            b"r\n{\"count\", \"dim\"}\n{\"count\":",
            b"r\n{\"count\": 0, \"count\": 1, \"dim\": 1}\nabcd{}\n",
            b"r\n{\"count\": -1, \"dim\": 2}\nab\ncd",
        ] {
            assert_eq!(replayed(odd, &asked).0, odd, "{odd:?}");
        }
    }
}
