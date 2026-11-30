//! A strict TOML subset (ADR-0118 section 4.1): `[table]` and `[[array]]` headers, `key = value`
//! with bare keys, basic strings, unsigned decimal integers, booleans and flat arrays of strings
//! or of integers, `#` comments. Every other TOML form is refused with its line.
//! [`parse_with_floats`] also reads a decimal float (ADR-0136) for the files of other programs.
//!
//! ```toml
//! allowed_uids = [1000]
//!
//! [backup]
//! core = true
//!
//! [[state]]
//! exclude = [
//!   "*.lock",  # rebuilt
//!   "index",
//! ]
//! ```

/// A value of the subset.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A basic string with its escapes resolved.
    Str(String),
    /// A decimal integer from 0 to `i64::MAX`.
    Int(u64),
    /// `true` or `false`.
    Bool(bool),
    /// An array of strings; the empty array `[]` is this.
    Strs(Vec<String>),
    /// A non-empty array of integers.
    Ints(Vec<u64>),
    /// A finite float such as `10.0`, `-1.5` or `1e3`; only [`parse_with_floats`] gives it.
    Float(f64),
}

/// One `key = value`.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The bare key.
    pub key: String,
    /// Its value.
    pub value: Value,
    /// The line of the key, from 1.
    pub line: usize,
}

/// One `[name]` or `[[name]]` header and the entries under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// The bare name between the brackets.
    pub name: String,
    /// Whether the header is `[[name]]`, one element of an array of tables.
    pub array: bool,
    /// The line of the header, from 1.
    pub line: usize,
    /// Its entries in file order, each key once.
    pub entries: Vec<Entry>,
}

/// A parsed file.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The entries before the first header, each key once.
    pub root: Vec<Entry>,
    /// The tables in file order; a `[name]` occurs once, a `[[name]]` once per header.
    pub tables: Vec<Table>,
}

/// Why a text is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The line of the fault, from 1.
    pub line: usize,
    /// The fault, one line without the file or line.
    pub reason: String,
}

/// Parses `text`.
///
/// # Errors
/// The first fault: a form outside the subset, a key given twice in one table, a `[name]` given
/// twice or a name used both as `[name]` and `[[name]]` or as a top-level key.
pub fn parse(text: &str) -> Result<Document, Error> {
    Parser {
        text,
        pos: 0,
        line: 1,
        floats: false,
    }
    .document()
}

/// Parses `text` as [`parse`] does, but reads a decimal float outside an array as
/// [`Value::Float`] (ADR-0136): an optional sign, an integer part without a leading zero, then a
/// fraction `.digits`, an exponent `e[sign]digits` or both, underscores only between digits.
/// `inf`, `nan`, a float out of range and an array holding a float are still refused.
///
/// # Errors
/// As [`parse`], and a malformed float.
pub fn parse_with_floats(text: &str) -> Result<Document, Error> {
    Parser {
        text,
        pos: 0,
        line: 1,
        floats: true,
    }
    .document()
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    line: usize,
    floats: bool,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
            if c == '\n' {
                self.line += 1;
            }
        }
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.bump();
        }
        found
    }

    fn fail<T>(&self, reason: impl Into<String>) -> Result<T, Error> {
        Err(Error {
            line: self.line,
            reason: reason.into(),
        })
    }

    fn skip_blank(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n')) {
                self.bump();
            }
        }
    }

    fn eat_newline(&mut self) -> bool {
        if self.rest().starts_with("\r\n") {
            self.bump();
        }
        self.eat('\n')
    }

    /// Blanks, an optional comment and the end of the line or of the text.
    fn end_of_line(&mut self, after: &str) -> Result<(), Error> {
        self.skip_blank();
        self.skip_comment();
        if self.peek().is_none() || self.eat_newline() {
            Ok(())
        } else {
            self.fail(format!("unexpected text after the {after}"))
        }
    }

    fn document(mut self) -> Result<Document, Error> {
        let mut doc = Document {
            root: Vec::new(),
            tables: Vec::new(),
        };
        loop {
            self.skip_blank();
            match self.peek() {
                None => return Ok(doc),
                Some('#' | '\n' | '\r') => self.end_of_line("value")?,
                Some('[') => {
                    let table = self.header(&doc)?;
                    doc.tables.push(table);
                }
                Some(_) => {
                    let entry = self.entry()?;
                    let entries = match doc.tables.last_mut() {
                        Some(table) => &mut table.entries,
                        None => &mut doc.root,
                    };
                    if entries.iter().any(|e| e.key == entry.key) {
                        return Err(Error {
                            line: entry.line,
                            reason: format!("duplicate key {}", entry.key),
                        });
                    }
                    entries.push(entry);
                }
            }
        }
    }

    fn header(&mut self, doc: &Document) -> Result<Table, Error> {
        let line = self.line;
        self.bump();
        let array = self.eat('[');
        self.skip_blank();
        let name = self.key()?;
        if !self.eat(']') || (array && !self.eat(']')) {
            let close = if array { "]]" } else { "]" };
            return self.fail(format!("expected {close} after the table name"));
        }
        self.end_of_line("header")?;
        let clash = if doc.root.iter().any(|e| e.key == name) {
            Some(format!("{name} is both a key and a table"))
        } else {
            doc.tables
                .iter()
                .find(|t| t.name == name && !(array && t.array))
                .map(|t| {
                    if t.array == array {
                        format!("table [{name}] given twice")
                    } else {
                        format!("{name} is both a table and an array of tables")
                    }
                })
        };
        if let Some(reason) = clash {
            return Err(Error { line, reason });
        }
        Ok(Table {
            name,
            array,
            line,
            entries: Vec::new(),
        })
    }

    /// A bare key and the blanks after it.
    fn key(&mut self) -> Result<String, Error> {
        let len = self
            .rest()
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(self.rest().len());
        if len == 0 {
            return match self.peek() {
                Some('"' | '\'') => self.fail("quoted keys are not supported"),
                _ => self.fail("expected a bare key of [A-Za-z0-9_-]"),
            };
        }
        let key = self.rest()[..len].to_owned();
        self.pos += len;
        self.skip_blank();
        if self.peek() == Some('.') {
            return self.fail("dotted keys are not supported");
        }
        Ok(key)
    }

    fn entry(&mut self) -> Result<Entry, Error> {
        let line = self.line;
        let key = self.key()?;
        if !self.eat('=') {
            return self.fail("expected key = value");
        }
        self.skip_blank();
        let value = self.value()?;
        self.end_of_line("value")?;
        Ok(Entry { key, value, line })
    }

    fn value(&mut self) -> Result<Value, Error> {
        if self.rest().starts_with("\"\"\"") || self.rest().starts_with("'''") {
            return self.fail("multi-line strings are not supported");
        }
        match self.peek() {
            Some('"') => self.string().map(Value::Str),
            Some('\'') => self.fail("literal strings are not supported"),
            Some('{') => self.fail("inline tables are not supported"),
            Some('[') => self.array(),
            _ => self.scalar(),
        }
    }

    fn string(&mut self) -> Result<String, Error> {
        self.bump();
        let mut out = String::new();
        loop {
            match self.peek() {
                None | Some('\n') => return self.fail("unterminated string"),
                Some('"') => {
                    self.bump();
                    return Ok(out);
                }
                Some('\\') => {
                    self.bump();
                    let c = match self.peek() {
                        Some('t') => '\t',
                        Some('n') => '\n',
                        Some('"') => '"',
                        Some('\\') => '\\',
                        _ => return self.fail("unsupported escape (only \\t \\n \\\" \\\\)"),
                    };
                    self.bump();
                    out.push(c);
                }
                Some(c) if c.is_control() => return self.fail("control character in a string"),
                Some(c) => {
                    self.bump();
                    out.push(c);
                }
            }
        }
    }

    /// Blanks, comments and line ends inside an array.
    fn skip_array_space(&mut self) {
        loop {
            self.skip_blank();
            self.skip_comment();
            if !self.eat_newline() {
                return;
            }
        }
    }

    fn array(&mut self) -> Result<Value, Error> {
        let start = self.line;
        let unterminated = || Error {
            line: start,
            reason: "unterminated array".into(),
        };
        self.bump();
        let mut strs = Vec::new();
        let mut ints = Vec::new();
        loop {
            self.skip_array_space();
            match self.peek() {
                None => return Err(unterminated()),
                Some(']') => {
                    self.bump();
                    break;
                }
                Some('[') => return self.fail("nested arrays are not supported"),
                Some(_) => {}
            }
            match self.value()? {
                Value::Str(s) => strs.push(s),
                Value::Int(n) => ints.push(n),
                _ => return self.fail("an array holds only strings or only integers"),
            }
            if !strs.is_empty() && !ints.is_empty() {
                return self.fail("an array mixes strings and integers");
            }
            self.skip_array_space();
            match self.peek() {
                None => return Err(unterminated()),
                Some(',') => self.bump(),
                Some(']') => {
                    self.bump();
                    break;
                }
                Some(_) => return self.fail("expected , or ] in an array"),
            }
        }
        Ok(if ints.is_empty() {
            Value::Strs(strs)
        } else {
            Value::Ints(ints)
        })
    }

    /// An integer, `true` or `false`; a float, date or other bare word is refused by its kind.
    fn scalar(&mut self) -> Result<Value, Error> {
        let len = self
            .rest()
            .find([' ', '\t', ',', ']', '#', '\n', '\r'])
            .unwrap_or(self.rest().len());
        let token = &self.rest()[..len];
        let value = match token {
            "" => return self.fail("expected a value"),
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ if token.bytes().all(|b| b.is_ascii_digit())
                && (len == 1 || !token.starts_with('0')) =>
            {
                let n = token
                    .parse::<u64>()
                    .ok()
                    .filter(|&n| i64::try_from(n).is_ok());
                match n {
                    Some(n) => Value::Int(n),
                    None => return self.fail("integer out of range"),
                }
            }
            _ if is_date(token) => return self.fail("dates are not supported"),
            _ if self.floats && is_float(token) && !is_inf_nan(token) => match float_of(token) {
                Some(n) if n.is_finite() => Value::Float(n),
                Some(_) => return self.fail("float out of range"),
                None => return self.fail("malformed float"),
            },
            _ if is_float(token) => return self.fail("floats are not supported"),
            _ if token.starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '-') => {
                return self.fail(
                    "an integer is decimal digits without a sign, a leading zero or an underscore",
                );
            }
            _ => return self.fail("unsupported value"),
        };
        self.pos += len;
        Ok(value)
    }
}

/// `YYYY-MM-DD...` or `HH:MM...`: a TOML date, date-time or time.
fn is_date(token: &str) -> bool {
    let b = token.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    (digits(0..4) && b.get(4) == Some(&b'-')) || (digits(0..2) && b.get(2) == Some(&b':'))
}

fn is_inf_nan(token: &str) -> bool {
    matches!(token.trim_start_matches(['+', '-']), "inf" | "nan")
}

/// The value of a TOML decimal float, or `None` when `token` is not one.
fn float_of(token: &str) -> Option<f64> {
    let unsigned = token
        .strip_prefix('+')
        .or_else(|| token.strip_prefix('-'))
        .unwrap_or(token);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (unsigned, None),
    };
    let (int, fraction) = match mantissa.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (mantissa, None),
    };
    let int_ok = digits(int) && (int == "0" || !int.starts_with('0'));
    let exponent_ok = exponent.is_none_or(|e| {
        digits(
            e.strip_prefix('+')
                .or_else(|| e.strip_prefix('-'))
                .unwrap_or(e),
        )
    });
    if !int_ok
        || (fraction.is_none() && exponent.is_none())
        || !fraction.is_none_or(digits)
        || !exponent_ok
    {
        return None;
    }
    token.replace('_', "").parse().ok()
}

/// Decimal digits, with single underscores only between two digits.
fn digits(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        && !s.starts_with('_')
        && !s.ends_with('_')
        && !s.contains("__")
}

fn is_float(token: &str) -> bool {
    let unsigned = token.trim_start_matches(['+', '-']);
    if unsigned == "inf" || unsigned == "nan" {
        return true;
    }
    unsigned.starts_with(|c: char| c.is_ascii_digit())
        && unsigned.contains(['.', 'e', 'E'])
        && unsigned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-' | '_'))
}
