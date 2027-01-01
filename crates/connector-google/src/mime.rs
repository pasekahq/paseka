//! What a connector indexes of an RFC 5322 message: a header field unfolded with its RFC 2047
//! encoded words decoded, and the first `text/plain` part of its MIME body (RFC 2045, RFC 2046)
//! that is not an attachment, its transfer encoding and charset decoded. UTF-8, US-ASCII,
//! ISO-8859-1, windows-1251, KOI8-R and KOI8-U are decoded; any other charset is read as UTF-8
//! with replacement characters.

use crate::b64;

/// Most levels of nested multipart bodies read.
const MAX_DEPTH: usize = 8;

/// The code points of the bytes 0x80 to 0xBF of windows-1251; the letters from 0xC0 on follow
/// each other from U+0410. 0x98 has none.
const WINDOWS_1251: [u16; 64] = [
    0x0402, 0x0403, 0x201A, 0x0453, 0x201E, 0x2026, 0x2020, 0x2021, 0x20AC, 0x2030, 0x0409, 0x2039,
    0x040A, 0x040C, 0x040B, 0x040F, 0x0452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0xFFFD, 0x2122, 0x0459, 0x203A, 0x045A, 0x045C, 0x045B, 0x045F, 0x00A0, 0x040E, 0x045E, 0x0408,
    0x00A4, 0x0490, 0x00A6, 0x00A7, 0x0401, 0x00A9, 0x0404, 0x00AB, 0x00AC, 0x00AD, 0x00AE, 0x0407,
    0x00B0, 0x00B1, 0x0406, 0x0456, 0x0491, 0x00B5, 0x00B6, 0x00B7, 0x0451, 0x2116, 0x0454, 0x00BB,
    0x0458, 0x0405, 0x0455, 0x0457,
];

/// The code points of the bytes 0x80 to 0xFF of KOI8-R (RFC 1489).
const KOI8_R: [u16; 128] = [
    0x2500, 0x2502, 0x250C, 0x2510, 0x2514, 0x2518, 0x251C, 0x2524, 0x252C, 0x2534, 0x253C, 0x2580,
    0x2584, 0x2588, 0x258C, 0x2590, 0x2591, 0x2592, 0x2593, 0x2320, 0x25A0, 0x2219, 0x221A, 0x2248,
    0x2264, 0x2265, 0x00A0, 0x2321, 0x00B0, 0x00B2, 0x00B7, 0x00F7, 0x2550, 0x2551, 0x2552, 0x0451,
    0x2553, 0x2554, 0x2555, 0x2556, 0x2557, 0x2558, 0x2559, 0x255A, 0x255B, 0x255C, 0x255D, 0x255E,
    0x255F, 0x2560, 0x2561, 0x0401, 0x2562, 0x2563, 0x2564, 0x2565, 0x2566, 0x2567, 0x2568, 0x2569,
    0x256A, 0x256B, 0x256C, 0x00A9, 0x044E, 0x0430, 0x0431, 0x0446, 0x0434, 0x0435, 0x0444, 0x0433,
    0x0445, 0x0438, 0x0439, 0x043A, 0x043B, 0x043C, 0x043D, 0x043E, 0x043F, 0x044F, 0x0440, 0x0441,
    0x0442, 0x0443, 0x0436, 0x0432, 0x044C, 0x044B, 0x0437, 0x0448, 0x044D, 0x0449, 0x0447, 0x044A,
    0x042E, 0x0410, 0x0411, 0x0426, 0x0414, 0x0415, 0x0424, 0x0413, 0x0425, 0x0418, 0x0419, 0x041A,
    0x041B, 0x041C, 0x041D, 0x041E, 0x041F, 0x042F, 0x0420, 0x0421, 0x0422, 0x0423, 0x0416, 0x0412,
    0x042C, 0x042B, 0x0417, 0x0428, 0x042D, 0x0429, 0x0427, 0x042A,
];

/// The first header field `name` of `message`, unfolded, its encoded words decoded and trimmed;
/// none when the message has no such field.
pub fn header(message: &[u8], name: &str) -> Option<String> {
    let (head, _) = split(message);
    field(head, name).map(|value| decode_words(&value).trim().to_owned())
}

/// The first `text/plain` part of `message` that is not an attachment, decoded; none without
/// one.
pub fn plain_text(message: &[u8]) -> Option<String> {
    part_text(message, 0)
}

/// The plain text of the part `part` at nesting level `depth`.
fn part_text(part: &[u8], depth: usize) -> Option<String> {
    let (head, body) = split(part);
    let (media, params) = match field(head, "Content-Type") {
        Some(value) => media_type(&value),
        None => ("text/plain".to_owned(), Vec::new()),
    };
    if media.starts_with("multipart/") {
        if depth >= MAX_DEPTH {
            return None;
        }
        let boundary = param(&params, "boundary")?;
        return parts(body, boundary)
            .into_iter()
            .find_map(|inner| part_text(inner, depth + 1));
    }
    let attachment = field(head, "Content-Disposition")
        .is_some_and(|d| d.trim().to_ascii_lowercase().starts_with("attachment"));
    if media != "text/plain" || attachment {
        return None;
    }
    let encoding = field(head, "Content-Transfer-Encoding")
        .map(|e| e.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let bytes = match encoding.as_str() {
        "base64" => b64::decode(body)?,
        "quoted-printable" => quoted_printable(body, false),
        _ => body.to_vec(),
    };
    let charset = param(&params, "charset").unwrap_or("us-ascii");
    Some(
        known_text(charset, &bytes).unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned()),
    )
}

/// The header block and the body of `part`, split at its first empty line.
fn split(part: &[u8]) -> (&[u8], &[u8]) {
    for blank in [&b"\r\n"[..], &b"\n"[..]] {
        if let Some(body) = part.strip_prefix(blank) {
            return (&part[..0], body);
        }
    }
    let ends = [
        find(part, b"\r\n\r\n").map(|at| (at, at + 4)),
        find(part, b"\n\n").map(|at| (at, at + 2)),
    ];
    match ends.into_iter().flatten().min() {
        Some((end, start)) => (&part[..end], &part[start..]),
        None => (part, &part[part.len()..]),
    }
}

/// Where `needle` first starts in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The value of the first field `name` of the header block `head`, unfolded.
fn field(head: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let mut found: Option<String> = None;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with([' ', '\t']) {
            if let Some(value) = found.as_mut() {
                value.push_str(line);
            }
            continue;
        }
        if found.is_some() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case(name)
        {
            found = Some(value.to_owned());
        }
    }
    found
}

/// The media type of a `Content-Type` value, lowercase, and its parameters, names lowercase and
/// values unquoted.
fn media_type(value: &str) -> (String, Vec<(String, String)>) {
    let mut pieces = value.split(';');
    let media = pieces
        .next()
        .map(|m| m.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let params = pieces
        .filter_map(|piece| {
            let (name, value) = piece.split_once('=')?;
            Some((
                name.trim().to_ascii_lowercase(),
                value.trim().trim_matches('"').to_owned(),
            ))
        })
        .collect();
    (media, params)
}

/// The value of the parameter `name`.
fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// The parts of the multipart `body` delimited by `boundary`; a part left open at the end of the
/// body counts.
fn parts<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut open: Option<usize> = None;
    let mut at = 0;
    while at < body.len() {
        let end = body[at..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(body.len(), |p| at + p + 1);
        let line = body[at..end].trim_ascii_end();
        if let Some(rest) = line.strip_prefix(delimiter.as_bytes())
            && (rest.is_empty() || rest.starts_with(b"--"))
        {
            if let Some(start) = open {
                parts.push(without_line_break(&body[start..at]));
            }
            if !rest.is_empty() {
                return parts;
            }
            open = Some(end);
        }
        at = end;
    }
    if let Some(start) = open {
        parts.push(&body[start..]);
    }
    parts
}

/// `bytes` without the line break that ends it, which belongs to the next delimiter.
fn without_line_break(bytes: &[u8]) -> &[u8] {
    bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(bytes)
}

/// The bytes of quoted-printable `body` (RFC 2045 section 6.7), or of the `Q` encoding of an
/// encoded word when `word`, where `_` is a space.
fn quoted_printable(body: &[u8], word: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut at = 0;
    while at < body.len() {
        let byte = body[at];
        if byte == b'=' {
            let rest = &body[at + 1..];
            if rest.starts_with(b"\r\n") {
                at += 3;
                continue;
            }
            if rest.starts_with(b"\n") {
                at += 2;
                continue;
            }
            let digits = (
                rest.first().copied().and_then(hex),
                rest.get(1).copied().and_then(hex),
            );
            if let (Some(high), Some(low)) = digits {
                out.push((high << 4) | low);
                at += 3;
                continue;
            }
        }
        out.push(if word && byte == b'_' { b' ' } else { byte });
        at += 1;
    }
    out
}

/// The value of the hex digit `byte`.
fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// `bytes` in `charset` as text, for UTF-8, US-ASCII, ISO-8859-1, windows-1251, KOI8-R and KOI8-U;
/// none for another charset.
fn known_text(charset: &str, bytes: &[u8]) -> Option<String> {
    match charset.to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "us-ascii" | "ascii" => {
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
        "iso-8859-1" | "iso8859-1" | "latin1" => {
            Some(bytes.iter().copied().map(char::from).collect())
        }
        "windows-1251" | "cp1251" => Some(single_byte(bytes, windows_1251)),
        "koi8-r" => Some(single_byte(bytes, |byte| KOI8_R[usize::from(byte - 0x80)])),
        "koi8-u" => Some(single_byte(bytes, koi8_u)),
        _ => None,
    }
}

/// `bytes` as text: ASCII as it is, a byte from 0x80 on as the code point `high` gives it.
fn single_byte(bytes: &[u8], high: impl Fn(u8) -> u16) -> String {
    bytes
        .iter()
        .map(|&byte| {
            if byte.is_ascii() {
                char::from(byte)
            } else {
                char::from_u32(u32::from(high(byte))).unwrap_or(char::REPLACEMENT_CHARACTER)
            }
        })
        .collect()
}

/// The code point of `byte`, 0x80 or more, in windows-1251.
fn windows_1251(byte: u8) -> u16 {
    WINDOWS_1251
        .get(usize::from(byte - 0x80))
        .copied()
        .unwrap_or_else(|| 0x0410 + u16::from(byte - 0xC0))
}

/// The code point of `byte`, 0x80 or more, in KOI8-U (RFC 2319): KOI8-R with eight Ukrainian
/// letters.
fn koi8_u(byte: u8) -> u16 {
    match byte {
        0xA4 => 0x0454,
        0xA6 => 0x0456,
        0xA7 => 0x0457,
        0xAD => 0x0491,
        0xB4 => 0x0404,
        0xB6 => 0x0406,
        0xB7 => 0x0407,
        0xBD => 0x0490,
        _ => KOI8_R[usize::from(byte - 0x80)],
    }
}

/// `value` with each encoded word `=?charset?B|Q?text?=` of a known charset decoded, and the
/// white space between two adjacent encoded words dropped (RFC 2047 section 6.2).
fn decode_words(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        let (before, from) = rest.split_at(start);
        if let Some((text, len)) = encoded_word(from) {
            if !(after_word && before.trim().is_empty()) {
                out.push_str(before);
            }
            out.push_str(&text);
            rest = &from[len..];
            after_word = true;
        } else {
            out.push_str(before);
            out.push_str("=?");
            rest = &from[2..];
            after_word = false;
        }
    }
    out.push_str(rest);
    out
}

/// The text of the encoded word at the start of `from` and its length in bytes; none when it is
/// no encoded word or its charset is unknown.
fn encoded_word(from: &str) -> Option<(String, usize)> {
    let inner = from.strip_prefix("=?")?;
    let (charset, after) = inner.split_once('?')?;
    let (encoding, after) = after.split_once('?')?;
    let end = after.find("?=")?;
    let text = &after[..end];
    if [charset, encoding, text]
        .iter()
        .any(|piece| piece.contains(char::is_whitespace))
    {
        return None;
    }
    let bytes = match encoding {
        "B" | "b" => b64::decode(text.as_bytes())?,
        "Q" | "q" => quoted_printable(text.as_bytes(), true),
        _ => return None,
    };
    let len = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
    let charset = charset.split('*').next().unwrap_or(charset);
    Some((known_text(charset, &bytes)?, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folded_field_unfolds_and_its_encoded_words_decode() {
        let message = b"From: =?UTF-8?B?U2VuZGVyIMOJ?=\r\n <one@example.test>\r\nSubject: =?utf-8?Q?caf=C3=A9_plan?= =?ISO-8859-1?Q?_=E9t=E9?= and more\r\n\r\nbody";
        assert_eq!(
            header(message, "from").as_deref(),
            Some("Sender \u{c9} <one@example.test>")
        );
        assert_eq!(
            header(message, "Subject").as_deref(),
            Some("caf\u{e9} plan \u{e9}t\u{e9} and more")
        );
        assert_eq!(header(message, "Date"), None);
        assert_eq!(
            decode_words("a =?x-unknown?Q?b?= c"),
            "a =?x-unknown?Q?b?= c"
        );
    }

    #[test]
    fn the_first_plain_part_of_nested_multiparts_decodes_and_attachments_are_skipped() {
        let message = b"Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\n\
preamble\r\n\
--outer\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=a.txt\r\n\r\n\
not this\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=inner\r\n\r\n\
--inner\r\n\
Content-Type: text/html\r\n\r\n\
<p>no</p>\r\n\
--inner\r\n\
Content-Type: text/plain; charset=\"utf-8\"\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\r\n\
caf=C3=A9 at noon, a soft=\r\n\
\x20break\r\n\
--inner--\r\n\
--outer--\r\n";
        assert_eq!(
            plain_text(message).as_deref(),
            Some("caf\u{e9} at noon, a soft break")
        );
        let encoded = b"Content-Type: text/plain; charset=iso-8859-1\r\n\
Content-Transfer-Encoding: base64\r\n\r\n6XTp\r\n";
        assert_eq!(plain_text(encoded).as_deref(), Some("\u{e9}t\u{e9}"));
        assert_eq!(
            plain_text(b"Subject: s\n\nplain body\n").as_deref(),
            Some("plain body\n")
        );
        assert_eq!(plain_text(b"Content-Type: text/html\r\n\r\n<p>x</p>"), None);
    }

    #[test]
    fn cyrillic_charsets_decode_in_a_body_and_in_an_encoded_word() {
        // The Russian word for "hello".
        let word = "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}";
        let cases: [(&str, &[u8], &str, &str); 4] = [
            (
                "windows-1251",
                b"\xef\xf0\xe8\xe2\xe5\xf2",
                "7/Do4uXy",
                "=EF=F0=E8=E2=E5=F2",
            ),
            (
                "CP1251",
                b"\xef\xf0\xe8\xe2\xe5\xf2",
                "7/Do4uXy",
                "=EF=F0=E8=E2=E5=F2",
            ),
            (
                "koi8-r",
                b"\xd0\xd2\xc9\xd7\xc5\xd4",
                "0NLJ18XU",
                "=D0=D2=C9=D7=C5=D4",
            ),
            (
                "KOI8-U",
                b"\xd0\xd2\xc9\xd7\xc5\xd4",
                "0NLJ18XU",
                "=D0=D2=C9=D7=C5=D4",
            ),
        ];
        for (charset, raw, base64, quoted) in cases {
            for (encoding, body) in [
                ("8bit", raw),
                ("base64", base64.as_bytes()),
                ("quoted-printable", quoted.as_bytes()),
            ] {
                let mut message = format!(
                    "Subject: =?{charset}?B?{base64}?= =?{charset}?Q?_{quoted}?=\r\n\
                     Content-Type: text/plain; charset={charset}\r\n\
                     Content-Transfer-Encoding: {encoding}\r\n\r\n"
                )
                .into_bytes();
                message.extend_from_slice(body);
                assert_eq!(
                    plain_text(&message).as_deref(),
                    Some(word),
                    "{charset} {encoding}"
                );
                assert_eq!(
                    header(&message, "Subject"),
                    Some(format!("{word} {word}")),
                    "{charset}"
                );
            }
        }
    }

    #[test]
    fn cyrillic_tables_hold_the_letters_outside_the_russian_alphabet_and_the_signs() {
        assert_eq!(
            known_text("windows-1251", b"a\xa8\xb8\xb9\x88\x98\xc0\xff").as_deref(),
            Some("a\u{401}\u{451}\u{2116}\u{20ac}\u{fffd}\u{410}\u{44f}")
        );
        assert_eq!(
            known_text("koi8-r", b"a\xb3\xa3\xa4\x80\xc0\xff").as_deref(),
            Some("a\u{401}\u{451}\u{2553}\u{2500}\u{44e}\u{42a}")
        );
        assert_eq!(
            known_text("koi8-u", b"\xa4\xa6\xa7\xad\xb4\xb6\xb7\xbd").as_deref(),
            Some("\u{454}\u{456}\u{457}\u{491}\u{404}\u{406}\u{407}\u{490}")
        );
    }

    #[test]
    fn a_body_in_an_unknown_charset_is_read_as_utf_8() {
        assert_eq!(
            plain_text(b"Content-Type: text/plain; charset=x-unknown\r\n\r\na\xefb").as_deref(),
            Some("a\u{fffd}b")
        );
    }
}
