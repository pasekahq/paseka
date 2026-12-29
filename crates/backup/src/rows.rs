//! The rows copy of a database (ADR-0118 section 7.5): its schema and rows written as SQL text in
//! one read transaction, one statement per line and each table's rows in the order of its b-tree,
//! so that a row written once keeps its bytes in every later copy and restic stores only the
//! chunks around rows that changed; and the database rebuilt from that text by `restore`.
//!
//! The text is a script `sqlite3 new.db < copy` also runs. A statement that spans lines, which
//! only a schema statement can, follows a comment line that gives its length in bytes, so that
//! [`load`] reads statement by statement without parsing SQL.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::spool::{CHECK, replace, temporary};
use crate::sqlite::{CopyError, bounded, gone, remove};

/// The first line of every rows copy; its number changes with the format.
pub const HEADER: &str = "-- paseka-backup rows 1";
/// The comment line before a statement that spans lines; the statement's length in bytes follows.
const SPANS: &str = "-- next statement bytes ";
/// SQLite's default limit on the length of one statement, which the rebuild must stay within.
const MAX_STATEMENT: usize = 1_000_000_000;
/// The most line breaks of a TEXT written as a quoted literal. Each adds two levels to the
/// expression, whose depth SQLite limits to 1000 by default: 499 pass and 500 fail.
const MAX_BREAKS: usize = 400;
/// A line break within a quoted literal: the literal closed, the character, the literal opened.
const BREAK: &str = "'||char(10)||'";
/// The statement before the rows of `sqlite_sequence`, a table that exists only once a table with
/// `AUTOINCREMENT` was made.
const CLEAR_SEQUENCE: &str = "DELETE FROM sqlite_sequence;";
/// The names SQLite accepts for the rowid of a table, in the order tried.
const ROWID_NAMES: [&str; 3] = ["rowid", "_rowid_", "oid"];

/// Writes the rows copy of the database `source` over `dest` through a temporary file beside it,
/// once a database was built from it with [`load`] and removed again.
///
/// # Errors
/// [`CopyError::Gone`] when `source` does not exist when it is opened, else the failure of the
/// open, the read, the write, the rebuild or the rename.
pub fn dump(source: &Path, dest: &Path) -> Result<(), CopyError> {
    let (Some(dir), Some(tmp)) = (dest.parent(), temporary(dest)) else {
        return Err(CopyError::Failed("the copy has no file name".into()));
    };
    fs::create_dir_all(dir)
        .map_err(|e| CopyError::Failed(format!("the spool directory cannot be made: {e}")))?;
    let mut check = tmp.clone().into_os_string();
    check.push(CHECK);
    let check = PathBuf::from(check);
    remove(&tmp);
    remove(&check);
    let result = dump_into(source, &tmp)
        .and_then(|()| {
            load(&tmp, &check)
                .map_err(|e| CopyError::Failed(format!("the copy cannot be rebuilt: {e}")))
        })
        .and_then(|()| {
            replace(&tmp, dest)
                .map_err(|e| CopyError::Failed(format!("the copy cannot be put in place: {e}")))
        });
    remove(&check);
    if result.is_err() {
        remove(&tmp);
    }
    result
}

fn dump_into(source: &Path, tmp: &Path) -> Result<(), CopyError> {
    let failed = |what: &str, e: &dyn std::fmt::Display| CopyError::Failed(format!("{what}: {e}"));
    let src = match Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(src) => src,
        Err(_) if gone(source) => return Err(CopyError::Gone),
        Err(e) => return Err(failed("cannot be opened", &e)),
    };
    src.busy_timeout(Duration::from_secs(30))
        .and_then(|()| bounded(&src))
        .map_err(|e| failed("cannot be opened", &e))?;
    let file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)
        .map_err(|e| failed("the copy cannot be created", &e))?;
    let mut out = Out {
        w: BufWriter::with_capacity(1 << 16, file),
        row: String::new(),
    };
    // One read transaction: every table is read at the same commit while writers go on.
    src.execute_batch("BEGIN")
        .map_err(|e| failed("cannot be read", &e))?;
    let written = schema_and_rows(&src, &mut out);
    let ended = src.execute_batch("COMMIT");
    written.map_err(CopyError::Failed)?;
    ended.map_err(|e| failed("cannot be read", &e))?;
    // `replace` fsyncs the file before the rename.
    out.w
        .into_inner()
        .map(drop)
        .map_err(|e| failed("the copy cannot be written", &e.error()))
}

/// The text of the copy, from the read transaction of `conn`.
///
/// # Errors
/// One line's reason.
fn schema_and_rows(conn: &Connection, out: &mut Out) -> Result<(), String> {
    let read = |e: rusqlite::Error| format!("cannot be read: {e}");
    let pragma = |name: &str| -> Result<i64, String> {
        conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
            .map_err(read)
    };
    let encoding: String = conn
        .query_row("PRAGMA encoding", [], |row| row.get(0))
        .map_err(read)?;
    if encoding != "UTF-8" {
        return Err(format!(
            "its text encoding is {encoding}; a rows copy needs UTF-8, copy it with copy = \"pages\""
        ));
    }
    let virtual_table: Option<String> = conn
        .query_row(
            "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'virtual'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(read)?;
    if let Some(table) = virtual_table {
        return Err(format!(
            "the virtual table {table} has no rows copy; copy the database with copy = \"pages\""
        ));
    }
    let objects = objects(conn).map_err(read)?;
    out.line(HEADER)?;
    out.line("PRAGMA foreign_keys=OFF;")?;
    out.line(&format!("PRAGMA page_size={};", pragma("page_size")?))?;
    out.line(&format!("PRAGMA auto_vacuum={};", pragma("auto_vacuum")?))?;
    out.line("BEGIN TRANSACTION;")?;
    let mut sequence = false;
    for table in objects
        .iter()
        .filter(|o| o.kind == "table" && !o.internal())
    {
        let Some(sql) = &table.sql else { continue };
        out.statement(&format!("{sql};"))?;
        rows(conn, &table.name, out)?;
        sequence = sequence || autoincrement(conn, &table.name).map_err(read)?;
    }
    // The table outlives the last table with AUTOINCREMENT, but the rebuild then has none.
    if sequence {
        out.line(CLEAR_SEQUENCE)?;
        rows(conn, "sqlite_sequence", out)?;
    }
    for object in objects.iter().filter(|o| o.kind != "table") {
        if let Some(sql) = &object.sql {
            out.statement(&format!("{sql};"))?;
        }
    }
    out.line(&format!("PRAGMA user_version={};", pragma("user_version")?))?;
    out.line(&format!(
        "PRAGMA application_id={};",
        pragma("application_id")?
    ))?;
    out.line("COMMIT;")
}

/// One object of `sqlite_schema`.
struct Object {
    kind: String,
    name: String,
    sql: Option<String>,
}

impl Object {
    /// A table SQLite keeps itself: `sqlite_sequence`, whose rows follow the tables, and the
    /// statistics of `ANALYZE`, which a rows copy leaves out.
    fn internal(&self) -> bool {
        self.name
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("sqlite_"))
    }
}

/// The objects of the schema in the order they were made.
fn objects(conn: &Connection) -> rusqlite::Result<Vec<Object>> {
    let mut stmt = conn.prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY rowid")?;
    stmt.query_map([], |row| {
        Ok(Object {
            kind: row.get(0)?,
            name: row.get(1)?,
            sql: row.get(2)?,
        })
    })?
    .collect()
}

/// Whether the primary key of `table` is `AUTOINCREMENT`.
fn autoincrement(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let key: Option<String> = conn
        .query_row(
            "SELECT name FROM pragma_table_xinfo(?1) WHERE pk > 0",
            [table],
            |row| row.get(0),
        )
        .optional()?;
    let Some(key) = key else { return Ok(false) };
    let (.., auto) = conn.column_metadata(None, table, key.as_str())?;
    Ok(auto)
}

/// One column of `PRAGMA table_xinfo`.
struct Column {
    name: String,
    declared: String,
    pk: i64,
    hidden: i64,
}

/// The `INSERT` lines of every row of `table`, in the order of its b-tree. A rowid table keeps
/// each row's rowid: through its `INTEGER PRIMARY KEY`, else as a named column, as the sqlite3
/// shell's `--preserve-rowids` does; a generated column is left to SQLite.
fn rows(conn: &Connection, table: &str, out: &mut Out) -> Result<(), String> {
    let read = |e: rusqlite::Error| format!("{table} cannot be read: {e}");
    let without_rowid: bool = conn
        .query_row(
            "SELECT wr FROM pragma_table_list WHERE schema = 'main' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .map_err(read)?;
    let mut stmt = conn
        .prepare("SELECT name, type, pk, hidden FROM pragma_table_xinfo(?1) ORDER BY cid")
        .map_err(read)?;
    let columns: Vec<Column> = stmt
        .query_map([table], |row| {
            Ok(Column {
                name: row.get(0)?,
                declared: row.get(1)?,
                pk: row.get(2)?,
                hidden: row.get(3)?,
            })
        })
        .map_err(read)?
        .collect::<rusqlite::Result<_>>()
        .map_err(read)?;
    let keys: Vec<&Column> = columns.iter().filter(|c| c.pk > 0).collect();
    let alias = matches!(keys.as_slice(), [key] if key.declared.eq_ignore_ascii_case("INTEGER"));
    let rowid = if without_rowid || alias {
        None
    } else {
        ROWID_NAMES
            .into_iter()
            .find(|n| !columns.iter().any(|c| c.name.eq_ignore_ascii_case(n)))
    };
    let stored: Vec<&Column> = columns.iter().filter(|c| c.hidden == 0).collect();
    let mut select: Vec<String> = rowid.iter().map(|n| (*n).to_owned()).collect();
    select.extend(stored.iter().map(|c| ident(&c.name)));
    let mut prefix = format!("INSERT INTO {}", ident(table));
    if rowid.is_some() || stored.len() != columns.len() {
        prefix.push('(');
        prefix.push_str(&select.join(","));
        prefix.push(')');
    }
    prefix.push_str(" VALUES(");
    // NOT INDEXED: the table's own b-tree, never a covering index, so the order is the table's.
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {} FROM {} NOT INDEXED",
            select.join(","),
            ident(table)
        ))
        .map_err(read)?;
    let width = select.len();
    let mut found = stmt.query([]).map_err(read)?;
    while let Some(row) = found.next().map_err(read)? {
        out.row.clear();
        out.row.push_str(&prefix);
        for i in 0..width {
            if i > 0 {
                out.row.push(',');
            }
            value(&mut out.row, row.get_ref(i).map_err(read)?);
        }
        out.row.push_str(");");
        out.row_line()?;
    }
    Ok(())
}

/// `name` as an SQL identifier in double quotes.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// One value as an SQL literal that SQLite reads back to the same value and storage class.
fn value(out: &mut String, value: ValueRef<'_>) {
    match value {
        ValueRef::Null => out.push_str("NULL"),
        ValueRef::Integer(i) => out.push_str(&i.to_string()),
        ValueRef::Real(r) => out.push_str(&real(r)),
        ValueRef::Text(bytes) => text(out, bytes),
        ValueRef::Blob(bytes) => hex(out, "X'", bytes, "'"),
    }
}

/// A REAL as its shortest text that parses back to the same bits; SQLite stores no NaN.
fn real(r: f64) -> String {
    if r.is_infinite() {
        return if r > 0.0 { "9.0e999" } else { "-9.0e999" }.to_owned();
    }
    // `{:?}` writes a `.` or an exponent, so SQLite reads a REAL, never an INTEGER.
    format!("{r:?}")
}

/// TEXT in single quotes, with each line break as `char(10)` so that the statement stays on one
/// line; text that is not UTF-8 or holds NUL, which a quoted literal cannot carry, or that has more
/// than [`MAX_BREAKS`] line breaks, as its bytes.
fn text(out: &mut String, bytes: &[u8]) {
    match std::str::from_utf8(bytes) {
        Ok(s) if !s.contains('\0') && s.bytes().filter(|b| *b == b'\n').count() <= MAX_BREAKS => {
            out.push('\'');
            for c in s.chars() {
                match c {
                    '\'' => out.push_str("''"),
                    '\n' => out.push_str(BREAK),
                    c => out.push(c),
                }
            }
            out.push('\'');
        }
        _ => text_bytes(out, bytes),
    }
}

/// TEXT as its bytes in hex.
fn text_bytes(out: &mut String, bytes: &[u8]) {
    hex(out, "CAST(X'", bytes, "' AS TEXT)");
}

/// The row statement `statement` with each quoted literal of more than [`MAX_BREAKS`] line breaks,
/// which copies made before that limit hold and SQLite refuses, as its bytes.
fn shallow(statement: &str) -> Cow<'_, str> {
    if !statement.starts_with("INSERT INTO ") || statement.matches(BREAK).count() <= MAX_BREAKS {
        return Cow::Borrowed(statement);
    }
    let mut out = String::with_capacity(statement.len());
    let mut rest = statement;
    while let Some(open) = rest.find(['\'', '"']) {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        // Two halves of a name around a doubled quote are two names here, each kept as it is.
        let quoted = match rest.strip_prefix('"') {
            Some(name) => name.find('"').map(|end| (end + 2, None)),
            None => literal(rest),
        };
        let Some((end, long)) = quoted else { break };
        match long {
            Some(value) => text_bytes(&mut out, value.as_bytes()),
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The length of the quoted literal `sql` starts with, its line breaks included, and its value when
/// it has more than [`MAX_BREAKS`] of them; none when it is not closed.
fn literal(sql: &str) -> Option<(usize, Option<String>)> {
    let mut value = String::new();
    let mut breaks = 0;
    let mut at = 1;
    loop {
        let quote = at + sql[at..].find('\'')?;
        value.push_str(&sql[at..quote]);
        if sql[quote..].starts_with("''") {
            value.push('\'');
            at = quote + 2;
        } else if sql[quote..].starts_with(BREAK) {
            value.push('\n');
            breaks += 1;
            at = quote + BREAK.len();
        } else {
            return Some((quote + 1, (breaks > MAX_BREAKS).then_some(value)));
        }
    }
}

fn hex(out: &mut String, open: &str, bytes: &[u8], close: &str) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out.reserve(open.len() + bytes.len() * 2 + close.len());
    out.push_str(open);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out.push_str(close);
}

/// The copy as it is written.
struct Out {
    w: BufWriter<File>,
    /// The line of the row being written, reused.
    row: String,
}

impl Out {
    /// One statement on one line.
    fn line(&mut self, text: &str) -> Result<(), String> {
        if text.len() > MAX_STATEMENT {
            return Err(format!(
                "a statement of {} bytes passes SQLite's limit of {MAX_STATEMENT}",
                text.len()
            ));
        }
        self.w
            .write_all(text.as_bytes())
            .and_then(|()| self.w.write_all(b"\n"))
            .map_err(|e| format!("the copy cannot be written: {e}"))
    }

    /// One statement, after the line of its length when it spans lines.
    fn statement(&mut self, text: &str) -> Result<(), String> {
        if text.contains('\n') {
            self.line(&format!("{SPANS}{}", text.len()))?;
        }
        self.line(text)
    }

    /// The row line built in `row`.
    fn row_line(&mut self) -> Result<(), String> {
        let row = std::mem::take(&mut self.row);
        let result = self.line(&row);
        self.row = row;
        result
    }
}

/// Builds the database `dest`, which must not exist, from the rows copy `copy`, statement by
/// statement in the one transaction the copy opens and commits. The file is not synced: the caller
/// that keeps it does so.
///
/// # Errors
/// One line's reason: the copy cannot be read, is not a rows copy, ends before its `COMMIT`, or a
/// statement fails, named by its line.
pub fn load(copy: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(copy).map_err(|e| format!("cannot be read: {e}"))?;
    let mut reader = BufReader::with_capacity(1 << 16, file);
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|e| format!("the database cannot be created: {e}"))?;
    let conn = Connection::open_with_flags(
        dest,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("the database cannot be opened: {e}"))?;
    bounded(&conn)
        .and_then(|()| conn.pragma_update(None, "synchronous", "OFF"))
        .map_err(|e| format!("the database cannot be opened: {e}"))?;
    let mut line = Vec::new();
    if !next_line(&mut reader, &mut line, 1)? || line != HEADER.as_bytes() {
        return Err(format!(
            "is not a rows copy: its first line is not {HEADER}"
        ));
    }
    let mut at = 1usize;
    let mut spanned = Vec::new();
    while next_line(&mut reader, &mut line, at + 1)? {
        at += 1;
        let statement: &[u8] = if let Some(len) = line.strip_prefix(SPANS.as_bytes()) {
            let len: usize = std::str::from_utf8(len)
                .ok()
                .and_then(|l| l.parse().ok())
                .filter(|l| *l <= MAX_STATEMENT)
                .ok_or_else(|| format!("line {at}: a statement length that cannot be read"))?;
            spanned.clear();
            spanned.resize(len + 1, 0);
            reader
                .read_exact(&mut spanned)
                .map_err(|e| format!("line {at}: the statement cannot be read: {e}"))?;
            if spanned.pop() != Some(b'\n') {
                return Err(format!("line {at}: the statement does not end its line"));
            }
            at += 1;
            &spanned
        } else if line.is_empty() || line.starts_with(b"--") {
            continue;
        } else {
            &line
        };
        let text = std::str::from_utf8(statement).map_err(|_| format!("line {at} is not UTF-8"))?;
        // A copy made before the dump looked for AUTOINCREMENT clears a table that is not there.
        let absent = text == CLEAR_SEQUENCE
            && !conn
                .table_exists(None, "sqlite_sequence")
                .map_err(|e| format!("line {at}: {}", failed(&e)))?;
        if !absent {
            conn.execute_batch(&shallow(text))
                .map_err(|e| format!("line {at}: {}", failed(&e)))?;
        }
        at += text.bytes().filter(|b| *b == b'\n').count();
    }
    if !conn.is_autocommit() {
        return Err("it ends before its COMMIT".into());
    }
    conn.close()
        .map_err(|(_, e)| format!("the database cannot be closed: {e}"))
}

/// A statement's failure without the statement, which may be a row of any length.
fn failed(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqlInputError { msg, offset, .. } => format!("{msg} at byte {offset}"),
        e => e.to_string(),
    }
}

/// The next line of `reader` into `line` without its line break; false at the end.
///
/// # Errors
/// The line, numbered `at`, cannot be read or has no line break.
fn next_line(reader: &mut impl BufRead, line: &mut Vec<u8>, at: usize) -> Result<bool, String> {
    line.clear();
    match reader.read_until(b'\n', line) {
        Ok(0) => Ok(false),
        Ok(_) if line.pop() == Some(b'\n') => Ok(true),
        Ok(_) => Err(format!("line {at} is cut off")),
        Err(e) => Err(format!("cannot be read: {e}")),
    }
}
