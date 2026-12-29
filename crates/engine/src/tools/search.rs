// Port: THIRD_PARTY_NOTICES.md#ref-agent
//! `search_files`: lines matching a regular expression, or files whose name matches a glob,
//! in a file or under a directory, as a paged JSON result.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::path::{Component, Path};
use std::time::{Instant, SystemTime};

use paseka_contracts::generated::c4g;
use regex_lite::Regex;
use serde_json::{Map, Value, json};

use super::glob::Pattern;
use super::read::not_regular;
use super::redact::{Flags, Redactor};
use super::safety::read_block_error;
use super::tracker::{Call, Shared};
use super::walk::{self, End, Kind, Limit, MAX_SCAN_TIME, Step, Unreadable};
use super::{
    Args, Context, Interrupt, Output, SEARCH_FILES, Tool, arg_with, choice_arg, file_name,
    integer_arg, json_array, json_object, json_str, object_schema, py_int, realpath, resolve,
    text_arg, thousands,
};

/// Results one call returns when it names no `limit`.
pub const DEFAULT_LIMIT: usize = 50;
/// Most characters of a matching or context line shown.
pub const MAX_CONTENT_CHARS: usize = 500;
/// Most bytes of file content one call reads before it stops.
pub const MAX_SCAN_BYTES: u64 = 32 * 1024 * 1024;

/// Output lines read past `offset + limit` when `context` is set, for context lines and group
/// separators.
const CONTEXT_EXTRA: usize = 200;
/// From this many matches on, content matches are grouped under their path.
const DENSIFY_MIN_MATCHES: usize = 5;
/// A NUL byte in a file's first block marks it binary.
const BLOCK: usize = 8 * 1024;
/// Bytes read between two looks at the interrupt handle, and most bytes of a line matched at once
/// for a pattern whose matches are short: the time of a match grows with the length and with the
/// pattern.
const PIECE: usize = 32 * 1024;
/// Bytes a piece of a line over [`PIECE`] shares with the one before it.
const PIECE_OVERLAP: usize = 4 * 1024;
/// Most bytes of a line matched at once for a pattern whose match may be longer than
/// [`PIECE_OVERLAP`].
const LONG_PIECE: usize = 8 * PIECE;
/// Files a search by name keeps before it drops those past the page.
const KEPT_FILES: usize = 1000;
/// The `limit_reason` of a search a [`Limit`] stopped.
const SCAN_LIMIT: &str = "scan_limit";

const DESCRIPTION: &str = "Search file contents or find files by name. Use this instead of \
grep/rg/find/ls in terminal.

Content search (target='content'): Regex search inside files. Output modes: full matches with \
line numbers, file paths only, or match counts.

File search (target='files'): Find files by glob pattern (e.g., '*.py', '*config*'). Also use \
this instead of ls \u{2014} results sorted by modification time.";

/// `search_files`; `redactor` masks secrets in the matched lines it returns, `tracker` counts
/// repeated searches of the session.
pub(super) struct SearchFiles {
    pub(super) redactor: Redactor,
    pub(super) tracker: Shared,
}

impl Tool for SearchFiles {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: SEARCH_FILES.into(),
            description: DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "pattern": text_arg(
                        "Regex pattern for content search, or glob pattern \
                         (e.g., '*.py') for file search"
                    ),
                    "target": arg_with(
                        choice_arg(
                            &["content", "files"],
                            "'content' searches inside file contents, 'files' \
                             searches for files by name"
                        ),
                        "default",
                        "content".into()
                    ),
                    "path": arg_with(
                        text_arg(
                            "Directory or file to search in (default: current \
                             working directory)"
                        ),
                        "default",
                        ".".into()
                    ),
                    "file_glob": text_arg(
                        "Filter files by pattern in grep mode (e.g., '*.py' to \
                         only search Python files)"
                    ),
                    "limit": arg_with(
                        integer_arg("Maximum number of results to return (default: 50)"),
                        "default",
                        DEFAULT_LIMIT.into()
                    ),
                    "offset": arg_with(
                        integer_arg("Skip first N results for pagination (default: 0)"),
                        "default",
                        0.into()
                    ),
                    "output_mode": arg_with(
                        choice_arg(
                            &["content", "files_only", "count"],
                            "Output format for grep mode: 'content' shows matching \
                             lines with line numbers, 'files_only' lists file paths, \
                             'count' shows match counts per file"
                        ),
                        "default",
                        "content".into()
                    ),
                    "context": arg_with(
                        integer_arg(
                            "Number of context lines before and after each match \
                             (grep mode only)"
                        ),
                        "default",
                        0.into()
                    )
                }),
                &["pattern"],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, ctx: Context<'_>) -> Output {
        let request = match Request::parse(&Args(input)) {
            Ok(request) => request,
            Err(e) => return Output::error(e),
        };
        let count = self.tracker.lock().repeat(Call::Search {
            pattern: request.pattern.to_owned(),
            target: request.target.to_owned(),
            path: request.path.to_owned(),
            file_glob: request.file_glob.unwrap_or("").to_owned(),
            limit: request.limit,
            offset: request.offset,
        });
        if count >= 4 {
            return Output::error_with(
                format!(
                    "BLOCKED: You have run this exact search {count} times in a row. The results \
                     have NOT changed. You already have this information. STOP re-searching and \
                     proceed with your task."
                ),
                [
                    ("pattern", json_str(request.pattern)),
                    ("already_searched", count.to_string()),
                ],
            );
        }
        if let Some(error) = read_block_error(&realpath(&resolve(ctx.cwd, request.path))) {
            return Output::error(error);
        }
        let warning = (count >= 3).then(|| {
            format!(
                "You have run this exact search {count} times consecutively. The results have \
                 not changed. Use the information you already have."
            )
        });
        request.run(ctx, self.redactor, warning.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Content,
    FilesOnly,
    Count,
}

struct Request<'a> {
    pattern: &'a str,
    /// The target as named, `grep` and `find` mapped to `content` and `files`.
    target: &'a str,
    files: bool,
    path: &'a str,
    file_glob: Option<&'a str>,
    limit: usize,
    offset: usize,
    mode: Mode,
    context: usize,
}

impl<'a> Request<'a> {
    fn parse(args: &Args<'a>) -> Result<Self, String> {
        let target = match args.opt_str("target")? {
            None | Some("grep") => "content",
            Some("find") => "files",
            Some(target) => target,
        };
        let mode = match args.opt_str("output_mode")? {
            Some("files_only") => Mode::FilesOnly,
            Some("count") => Mode::Count,
            _ => Mode::Content,
        };
        Ok(Self {
            pattern: args.opt_str("pattern")?.unwrap_or(""),
            target,
            files: target == "files",
            path: args.opt_str("path")?.unwrap_or("."),
            file_glob: args.opt_str("file_glob")?.filter(|g| !g.is_empty()),
            limit: coerce(args.present("limit"), DEFAULT_LIMIT, 1),
            offset: coerce(args.present("offset"), 0, 0),
            mode,
            context: coerce(args.present("context"), 0, 0),
        })
    }

    /// Runs the search; `warning` is the repeat warning its result carries.
    fn run(&self, ctx: Context<'_>, redactor: Redactor, warning: Option<&str>) -> Output {
        let root = resolve(ctx.cwd, self.path);
        let shown = if self.path.starts_with('~') {
            root.display().to_string()
        } else {
            self.path.to_owned()
        };
        let Ok(meta) = fs::metadata(&root) else {
            return failure(&not_found(ctx.cwd, &shown), warning);
        };
        let found = if !self.files && !meta.is_dir() && !meta.is_file() {
            Err(format!("Search failed: {}", not_regular(&shown)))
        } else if self.files {
            self.find(&root, &shown, meta.is_dir(), ctx.interrupt)
        } else {
            self.grep(&root, &shown, meta.is_dir(), ctx.interrupt)
        };
        match found {
            Ok(mut found) => {
                let omitted = found.omit_read_blocked(ctx.cwd);
                let file_read = Flags {
                    file_read: true,
                    ..Flags::default()
                };
                for hit in &mut found.matches {
                    if let Cow::Owned(redacted) = redactor.sensitive_text(&hit.content, file_read) {
                        hit.content = redacted;
                    }
                }
                self.render(&found, omitted, warning)
            }
            Err(e) => failure(&e, warning),
        }
    }

    /// Lines read before the search stops, as the reference's `head -n` over its search output.
    fn fetch_limit(&self) -> usize {
        let extra = if self.context > 0 { CONTEXT_EXTRA } else { 0 };
        self.offset.saturating_add(self.limit).saturating_add(extra)
    }

    /// Files whose name matches the pattern, newest first.
    #[cold]
    fn find(
        &self,
        root: &Path,
        shown: &str,
        is_dir: bool,
        interrupt: &Interrupt,
    ) -> Result<Found, String> {
        let name = if self.pattern.starts_with("**/") || self.pattern.contains('/') {
            self.pattern.rsplit('/').next().unwrap_or("")
        } else {
            self.pattern
        };
        let glob = if name.starts_with('*') {
            name.to_owned()
        } else {
            format!("*{name}")
        };
        let glob = Pattern::parse(&glob).map_err(|e| format!("Search failed: {e}"))?;
        let fetch = self.offset.saturating_add(self.limit);
        let newest = |files: &mut Vec<(SystemTime, String)>| {
            crate::sort::sort_by(files, |a, b| b.0.cmp(&a.0));
            files.truncate(fetch);
        };
        let mut files: Vec<(SystemTime, String)> = Vec::new();
        let mut stop = None;
        if is_dir {
            let until = Instant::now() + MAX_SCAN_TIME;
            let walked = walk::walk(root, until, interrupt, |comps, path, kind| {
                if kind == Kind::File && glob.matches(&comps[comps.len() - 1..]) {
                    files.push((modified(path), join(shown, comps)));
                    if files.len() >= fetch.saturating_mul(2).max(KEPT_FILES) {
                        newest(&mut files);
                    }
                }
                Step::Continue
            })?;
            match walked.end {
                End::Interrupted => return Err("interrupted".into()),
                End::Limited(limit, comps) => stop = Some((limit, join(shown, &comps))),
                End::Complete | End::Stopped => {}
            }
        } else if glob.matches(&[file_name(root)]) {
            files.push((modified(root), shown.to_owned()));
        }
        newest(&mut files);
        let fetched = files.len();
        let page = files
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|(_, path)| path)
            .collect();
        Ok(Found {
            total: fetched,
            files: page,
            truncated: fetched >= fetch || stop.is_some(),
            stop,
            ..Found::default()
        })
    }

    /// Lines matching the pattern, as the output mode asks.
    #[cold]
    fn grep(
        &self,
        root: &Path,
        shown: &str,
        is_dir: bool,
        interrupt: &Interrupt,
    ) -> Result<Found, String> {
        let regex = Regex::new(self.pattern).map_err(|e| format!("Search failed: {e}"))?;
        let filter = self
            .file_glob
            .map(Pattern::parse)
            .transpose()
            .map_err(|e| format!("Search failed: {e}"))?;
        let mut scan = Scan {
            regex,
            mode: self.mode,
            context: self.context,
            budget: self.fetch_limit(),
            offset: self.offset,
            limit: self.limit,
            interrupt,
            open_ended: OnceCell::new(),
            out: Found::default(),
            lines: 0,
            read: 0,
            until: Instant::now() + MAX_SCAN_TIME,
            separator_due: false,
            unreadable: Unreadable::default(),
        };
        let until = scan.until;
        let wanted = |comps: &[String]| match &filter {
            None => true,
            Some(f) if f.is_name() => f.matches(&comps[comps.len() - 1..]),
            Some(f) => f.matches(comps),
        };
        let mut halt = None;
        let mut stopped_at = shown.to_owned();
        if is_dir {
            let walked = walk::walk(root, until, interrupt, |comps, path, kind| {
                match kind {
                    Kind::Dir => {
                        return match &filter {
                            Some(f) if !f.is_name() && !f.may_match_below(comps) => Step::Prune,
                            _ => Step::Continue,
                        };
                    }
                    Kind::File if wanted(comps) => {}
                    Kind::File | Kind::Symlink | Kind::Other => return Step::Continue,
                }
                let display = join(shown, comps);
                match scan.file(path, &display) {
                    Ok(None) => Step::Continue,
                    Ok(Some(stop)) => {
                        halt = Some(stop);
                        stopped_at = display;
                        Step::Stop
                    }
                    Err(e) => {
                        scan.unreadable.note(&display, &e);
                        Step::Continue
                    }
                }
            })?;
            scan.unreadable.absorb(walked.unreadable);
            match walked.end {
                End::Limited(limit, comps) => {
                    halt = Some(Halt::Limit(limit));
                    stopped_at = join(shown, &comps);
                }
                End::Interrupted => halt = Some(Halt::Interrupted),
                End::Complete | End::Stopped => {}
            }
        } else if admits_file(filter.as_ref(), root) {
            halt = scan
                .file(root, shown)
                .map_err(|e| format!("Search failed: {shown}: {e}"))?;
        }
        let mut found = scan.out;
        match halt {
            Some(Halt::Interrupted) => return Err("interrupted".into()),
            Some(Halt::Limit(limit)) => found.stop = Some((limit, stopped_at)),
            Some(Halt::Fetched) | None => {}
        }
        let empty = found.matches.is_empty() && found.files.is_empty() && found.counts.is_empty();
        if let (true, None, Some(first)) = (empty, &found.stop, scan.unreadable.first()) {
            return Err(format!("Search failed: {first}"));
        }
        found.truncated = found.stop.is_some()
            || (self.mode == Mode::Content && found.total > self.offset.saturating_add(self.limit));
        Ok(found)
    }

    #[cold]
    fn render(&self, found: &Found, omitted: usize, warning: Option<&str>) -> Output {
        let mut fields = vec![("total_count", found.total.to_string())];
        if found.matches.len() >= DENSIFY_MIN_MATCHES {
            fields.push((
                "matches_format",
                json_str(
                    "path-grouped: each file path on its own line, followed by indented \
                     '<line>: <content>' rows for matches in that file",
                ),
            ));
            fields.push(("matches_text", json_str(&densify(&found.matches))));
        } else if !found.matches.is_empty() {
            let matches = found.matches.iter().map(|m| {
                json_object([
                    ("path", json_str(&m.path)),
                    ("line", m.line.to_string()),
                    ("content", json_str(&m.content)),
                ])
            });
            fields.push(("matches", json_array(matches)));
        }
        if !found.files.is_empty() {
            fields.push(("files", json_array(found.files.iter().map(|f| json_str(f)))));
        }
        if !found.counts.is_empty() {
            let counts = found
                .counts
                .iter()
                .map(|(path, n)| (path.as_str(), n.to_string()));
            fields.push(("counts", json_object(counts)));
        }
        if found.truncated {
            fields.push(("truncated", "true".into()));
        }
        if let Some((limit, at)) = &found.stop {
            fields.push(("limit_reason", json_str(SCAN_LIMIT)));
            fields.push(("_incomplete", json_str(&self.incomplete(*limit, at))));
        }
        if omitted > 0 {
            let note = format!(
                "{omitted} result(s) omitted because they target credential, token, cache, or \
                 secret-bearing environment files."
            );
            fields.push(("_omitted", json_str(&note)));
        }
        if let Some((path, line)) = &found.first_partial {
            let note = format!(
                "{} long line(s) without a match were searched only in part, the first at \
                 {path}:{line}: a match longer than {} KiB may be missing. Use a pattern that \
                 matches less text, without `.*`.",
                found.partial,
                PIECE_OVERLAP / 1024
            );
            fields.push(("_partial", json_str(&note)));
        }
        if let Some(warning) = warning {
            fields.push(("_warning", json_str(warning)));
        }
        let mut text = json_object(fields);
        let next = self.offset.saturating_add(self.limit);
        // A search a limit stopped has no more results at a higher offset, unless its page is full.
        if found.truncated && (found.stop.is_none() || found.total >= next) {
            let _ = write!(
                text,
                "\n\n[Hint: Results truncated. Use offset={next} to see more, or narrow with a \
                 more specific pattern or file_glob.]"
            );
        }
        Output::ok(text)
    }

    /// What a search that `limit` stopped at the path `at` says: that it is incomplete, from where
    /// on, and how to search the rest.
    fn incomplete(&self, limit: Limit, at: &str) -> String {
        let reached = match limit {
            Limit::Bytes => format!(
                "it read {} MiB of file content, the most one call reads",
                MAX_SCAN_BYTES / (1024 * 1024)
            ),
            Limit::Entries => format!(
                "it read {} directory entries, the most one call reads",
                thousands(walk::MAX_SCAN_ENTRIES)
            ),
            Limit::Held => format!(
                "that directory has too many entries for this tool, which holds {} at most",
                thousands(walk::MAX_HELD_ENTRIES)
            ),
            Limit::Time => format!("its {} s were up", MAX_SCAN_TIME.as_secs()),
        };
        let narrow = match (limit, self.files) {
            (Limit::Held, true) => {
                "Search the other directories by `path`, and this one in terminal with `find <dir> \
                 -name <glob>`."
            }
            (Limit::Held, false) => {
                "Search the other directories by `path`, and this one in terminal with `grep -rnE \
                 <pattern> <dir>`."
            }
            (Limit::Bytes, _) => {
                "Search the subdirectories one by one with `path`, or read fewer files with a \
                 `file_glob` such as '*.md'. A file larger than that is for terminal: `grep -nE \
                 <pattern> <file>`."
            }
            (_, true) => "Search the subdirectories one by one with `path`.",
            (_, false) => {
                "Search the subdirectories one by one with `path`, or give a `file_glob` that \
                 names directories, such as 'docs/**/*.md': the others are then not entered."
            }
        };
        format!(
            "NOT EVERYTHING WAS SEARCHED: the search goes in name order and stopped at {at}, since \
             {reached}. What comes from there on was not searched, so a match may still be there. \
             {narrow}"
        )
    }
}

/// A matching line or, with `context`, a line around one.
struct Hit {
    path: String,
    line: usize,
    content: String,
}

/// The page of results and what the search counted.
#[derive(Default)]
struct Found {
    total: usize,
    matches: Vec<Hit>,
    files: Vec<String>,
    counts: Vec<(String, usize)>,
    truncated: bool,
    /// The limit that stopped the search, and the path it did not get past.
    stop: Option<(Limit, String)>,
    /// Lines [`Matched::Unknown`] was the answer for, and the path and number of the first.
    partial: usize,
    first_partial: Option<(String, usize)>,
}

impl Found {
    /// Drops the matches, files and counts whose path `read_file` refuses; how many it dropped.
    fn omit_read_blocked(&mut self, cwd: &Path) -> usize {
        let blocked = |path: &str| read_block_error(&realpath(&resolve(cwd, path))).is_some();
        let before = self.matches.len() + self.files.len() + self.counts.len();
        self.matches.retain(|m| !blocked(&m.path));
        self.files.retain(|f| !blocked(f));
        self.counts.retain(|(path, _)| !blocked(path));
        before - (self.matches.len() + self.files.len() + self.counts.len())
    }
}

/// Whether a line matches the pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matched {
    Yes,
    No,
    /// No match was found, and one longer than [`PIECE_OVERLAP`] may have been missed.
    Unknown,
}

/// Why the search stopped before covering everything.
#[derive(Debug, Clone, Copy)]
enum Halt {
    /// The fetch limit of output lines is reached.
    Fetched,
    Limit(Limit),
    Interrupted,
}

/// A content search in progress over the output line stream of the reference's search.
struct Scan<'a> {
    regex: Regex,
    /// The pattern with one more character after it, once [`Scan::matches`] needed it.
    open_ended: OnceCell<Option<Regex>>,
    mode: Mode,
    context: usize,
    budget: usize,
    offset: usize,
    limit: usize,
    interrupt: &'a Interrupt,
    out: Found,
    /// Output lines produced so far, group separators included.
    lines: usize,
    read: u64,
    /// When the time of the search is up.
    until: Instant,
    /// A context group was shown, so the next one starts with a `--` separator.
    separator_due: bool,
    unreadable: Unreadable,
}

impl Scan<'_> {
    /// Scans one file; the outer `Err` is a read failure, `Some` ends the whole search.
    #[cold]
    fn file(&mut self, path: &Path, display: &str) -> io::Result<Option<Halt>> {
        let mut reader = BufReader::with_capacity(BLOCK, File::open(path)?);
        let block = reader.fill_buf()?;
        if block.contains(&0) {
            // The lines of a text file count its first block; a binary file has no lines.
            let n = block.len() as u64;
            if n > MAX_SCAN_BYTES - self.read {
                return Ok(Some(Halt::Limit(Limit::Bytes)));
            }
            self.read += n;
            return Ok(None);
        }
        let mut before: VecDeque<(usize, String)> = VecDeque::new();
        let mut last_shown: Option<usize> = None;
        let mut after = 0;
        let mut matched = 0;
        let mut bytes = Vec::new();
        let mut number = 0usize;
        loop {
            let left = MAX_SCAN_BYTES - self.read;
            bytes.clear();
            let n = (&mut reader).take(left + 1).read_until(b'\n', &mut bytes)? as u64;
            if n == 0 {
                break;
            }
            if n > left {
                return Ok(Some(Halt::Limit(Limit::Bytes)));
            }
            let piece = |read: u64| read / PIECE as u64;
            let due = piece(self.read) != piece(self.read + n);
            self.read += n;
            number += 1;
            if due && self.interrupt.is_interrupted() {
                return Ok(Some(Halt::Interrupted));
            }
            if due && Instant::now() >= self.until {
                return Ok(Some(Halt::Limit(Limit::Time)));
            }
            let line = String::from_utf8_lossy(&bytes);
            let line = line.strip_suffix('\n').unwrap_or(&line);
            let Some(hit) = self.matches(line) else {
                return Ok(Some(Halt::Interrupted));
            };
            if hit == Matched::Unknown {
                self.out.partial += 1;
                let first = &mut self.out.first_partial;
                first.get_or_insert_with(|| (display.to_owned(), number));
            }
            if hit != Matched::Yes {
                if after > 0 {
                    after -= 1;
                    if let Some(halt) = self.show(display, number, line, &mut last_shown) {
                        return Ok(Some(halt));
                    }
                } else if self.context > 0 && self.mode == Mode::Content {
                    if before.len() == self.context {
                        before.pop_front();
                    }
                    before.push_back((number, line.to_owned()));
                }
                continue;
            }
            matched += 1;
            match self.mode {
                Mode::FilesOnly => return Ok(self.push_file(display)),
                Mode::Count => continue,
                Mode::Content => {}
            }
            for (n, text) in before.drain(..) {
                if let Some(halt) = self.show(display, n, &text, &mut last_shown) {
                    return Ok(Some(halt));
                }
            }
            if let Some(halt) = self.show(display, number, line, &mut last_shown) {
                return Ok(Some(halt));
            }
            after = self.context;
        }
        if self.mode == Mode::Count && matched > 0 {
            self.out.total += matched;
            self.out.counts.push((display.to_owned(), matched));
            return Ok(self.next_line());
        }
        Ok(None)
    }

    /// Whether the pattern matches in `line`; none when the interrupt fired first. A line over
    /// [`PIECE`] is matched piece by piece. A hit is always one of the whole line, since a piece
    /// keeps the text before it for the assertions that look back, and for a pattern that may
    /// look ahead a match that ends with the piece is no hit unless a shorter one ends before it.
    /// For a pattern with long matches ([`may_match_long`]) the last [`LONG_PIECE`] of the line,
    /// often all of it, is matched as a whole; a longer line without a hit is `Unknown`.
    fn matches(&self, line: &str) -> Option<Matched> {
        let known = |hit| if hit { Matched::Yes } else { Matched::No };
        if line.len() <= PIECE {
            return Some(known(self.regex.is_match(line)));
        }
        let boundary = |mut at: usize| {
            while !line.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let pattern = self.regex.as_str();
        let long = may_match_long(pattern);
        if long {
            if self.interrupt.is_interrupted() {
                return None;
            }
            let tail = boundary(line.len().saturating_sub(LONG_PIECE));
            let hit = self.regex.is_match_at(line, tail);
            if hit || tail == 0 {
                return Some(known(hit));
            }
        }
        let looks_ahead = ["$", "\\b", "\\B", "\\z", "\\>", "\\<"]
            .iter()
            .any(|assertion| pattern.contains(assertion));
        let mut start = 0;
        loop {
            if self.interrupt.is_interrupted() {
                return None;
            }
            let end = boundary(line.len().min(start + PIECE));
            let piece = &line[..end];
            let last = end == line.len();
            let hit = if last || !looks_ahead {
                self.regex.is_match_at(piece, start)
            } else {
                let found = self.regex.find_at(piece, start);
                found.is_some_and(|m| {
                    m.end() < end || (long && self.matches_before_the_end(piece, start))
                })
            };
            if hit {
                return Some(Matched::Yes);
            }
            if last {
                return Some(if long { Matched::Unknown } else { Matched::No });
            }
            start = boundary(end - PIECE_OVERLAP);
        }
    }

    /// Whether the pattern matches in `piece` from `start` on with text of the piece left after
    /// the match, however far a longer match would go.
    fn matches_before_the_end(&self, piece: &str, start: usize) -> bool {
        self.open_ended
            .get_or_init(|| Regex::new(&format!("(?:{})(?s:.)", self.regex.as_str())).ok())
            .as_ref()
            .is_some_and(|open_ended| open_ended.is_match_at(piece, start))
    }

    /// Shows one content line, after a `--` separator when it does not continue the group.
    fn show(
        &mut self,
        display: &str,
        number: usize,
        line: &str,
        last_shown: &mut Option<usize>,
    ) -> Option<Halt> {
        let continues = last_shown.is_some_and(|last| number == last + 1);
        if self.context > 0
            && self.separator_due
            && !continues
            && let Some(halt) = self.next_line()
        {
            return Some(halt);
        }
        *last_shown = Some(number);
        self.separator_due = true;
        let index = self.out.total;
        self.out.total += 1;
        if index >= self.offset && index - self.offset < self.limit {
            let content = match line.char_indices().nth(MAX_CONTENT_CHARS) {
                Some((cut, _)) => &line[..cut],
                None => line,
            };
            self.out.matches.push(Hit {
                path: display.to_owned(),
                line: number,
                content: content.to_owned(),
            });
        }
        self.next_line()
    }

    fn push_file(&mut self, display: &str) -> Option<Halt> {
        let index = self.out.total;
        self.out.total += 1;
        if index >= self.offset && index - self.offset < self.limit {
            self.out.files.push(display.to_owned());
        }
        self.next_line()
    }

    /// Counts one output line; `Some` once the fetch limit is reached.
    fn next_line(&mut self) -> Option<Halt> {
        self.lines += 1;
        (self.lines >= self.budget).then_some(Halt::Fetched)
    }
}

/// Whether a match of `pattern` may be longer than [`PIECE_OVERLAP`], each character up to four
/// bytes long: it repeats something without a bound, or its length and its counts come to more.
/// Counts multiply where one may stand over another, in a pattern with a group or stacked counts,
/// and add up elsewhere. An escaped or bracketed repetition sign is taken for one that repeats,
/// which costs time and may note a line for nothing.
fn may_match_long(pattern: &str) -> bool {
    if pattern.contains(['*', '+']) {
        return true;
    }
    let nested = ["(", "}{", "?{"].iter().any(|s| pattern.contains(s));
    let mut longest = pattern.len();
    for counted in pattern.split('{').skip(1) {
        // Verbose mode reads a count without its white space.
        let counts: String = counted.split_whitespace().collect();
        let counts = counts.split('}').next().unwrap_or("");
        let most = counts.rsplit(',').next().unwrap_or("");
        if most.is_empty() {
            return true;
        }
        // What is no number is the hexadecimal code of a character.
        let most = most.parse::<usize>().unwrap_or(1).max(1);
        longest = if nested {
            longest.saturating_mul(most)
        } else {
            longest.saturating_add(most)
        };
    }
    longest.saturating_mul(4) > PIECE_OVERLAP
}

/// Content matches grouped under their path: the path on its own line, then `  <line>: <text>`.
fn densify(matches: &[Hit]) -> String {
    let mut lines = Vec::new();
    let mut current: Option<&str> = None;
    for m in matches {
        if current != Some(m.path.as_str()) {
            lines.push(m.path.clone());
            current = Some(&m.path);
        }
        lines.push(format!("  {}: {}", m.line, m.content.trim_end()));
    }
    lines.join("\n")
}

/// The failed result `{"total_count": 0, "error": ...}` with the repeat `warning` if any.
fn failure(error: &str, warning: Option<&str>) -> Output {
    let mut fields = vec![("total_count", "0".into()), ("error", json_str(error))];
    if let Some(warning) = warning {
        fields.push(("_warning", json_str(warning)));
    }
    Output {
        content: json_object(fields),
        is_error: true,
    }
}

/// `Path not found: <path>`, with up to five entries of its parent whose names resemble it.
fn not_found(cwd: &Path, shown: &str) -> String {
    let mut text = format!("Path not found: {shown}");
    let (parent, query) = match shown.rsplit_once('/') {
        Some(("", query)) => ("/", query),
        Some((parent, query)) => (parent, query),
        None => (".", shown),
    };
    if query.is_empty() {
        return text;
    }
    let Ok(entries) = fs::read_dir(resolve(cwd, parent)) else {
        return text;
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    crate::sort::sort(&mut names);
    names.truncate(20);
    let query = query.to_lowercase();
    let prefix: String = query.chars().take(3).collect();
    let similar: Vec<String> = names
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            name.contains(&query) || query.contains(&name) || name.starts_with(&prefix)
        })
        .take(5)
        .map(|name| {
            if parent.ends_with('/') {
                format!("{parent}{name}")
            } else {
                format!("{parent}/{name}")
            }
        })
        .collect();
    if !similar.is_empty() {
        let _ = write!(text, ". Similar paths: {}", similar.join(", "));
    }
    text
}

/// `value` as Python's `int()` reads it, `default` when it cannot, never below `min`.
fn coerce(value: Option<&Value>, default: usize, min: usize) -> usize {
    py_int(value)
        .map_or(default, |n| usize::try_from(n.max(0)).unwrap_or(usize::MAX))
        .max(min)
}

/// Whether `filter` admits the single file `path`: a name glob by its file name, a path glob by
/// some trailing run of its components, the path a walk from one of its ancestors would see.
fn admits_file(filter: Option<&Pattern>, path: &Path) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let mut comps: Vec<String> = path
        .components()
        .rev()
        .map_while(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    comps.reverse();
    if filter.is_name() {
        return filter.matches(&comps[comps.len().saturating_sub(1)..]);
    }
    (0..comps.len()).any(|start| filter.matches(&comps[start..]))
}

/// The display path of a walked entry under the root shown as `shown`.
fn join(shown: &str, comps: &[String]) -> String {
    format!("{}/{}", shown.trim_end_matches('/'), comps.join("/"))
}

fn modified(path: &Path) -> SystemTime {
    fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use std::cell::OnceCell;
    use std::fs;

    use regex_lite::Regex;

    use super::{
        BLOCK, Found, Halt, Hit, Instant, Interrupt, Limit, MAX_SCAN_BYTES, MAX_SCAN_TIME, Mode,
        Path, Request, Scan, Unreadable, may_match_long,
    };

    #[test]
    fn a_pattern_may_match_long_when_its_repetitions_come_to_more_than_the_overlap() {
        for (pattern, long) in [
            ("needle", false),
            (".{0,200}user.{0,200}zzz", false),
            ("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}", false),
            ("(ab){20}", false),
            (r"\x{263a}", false),
            ("needle.*", true),
            ("a+b", true),
            ("a{3,}", true),
            ("a{1100}", true),
            ("a{600}b{600}", true),
            ("(a{40}){40}", true),
            ("a{40}{40}", true),
            ("a{40}?{40}", true),
            ("(?x)a{90 00}", true),
        ] {
            assert_eq!(may_match_long(pattern), long, "{pattern}");
        }
    }

    #[test]
    fn the_first_block_of_a_binary_file_counts_toward_the_byte_limit() {
        let path = std::env::temp_dir().join(format!("paseka-search-{}.bin", std::process::id()));
        fs::write(&path, vec![0u8; 3 * BLOCK]).unwrap();
        let interrupt = Interrupt::new();
        let mut scan = Scan {
            regex: Regex::new("x").unwrap(),
            mode: Mode::Content,
            context: 0,
            budget: 50,
            offset: 0,
            limit: 50,
            interrupt: &interrupt,
            open_ended: OnceCell::new(),
            out: Found::default(),
            lines: 0,
            read: 0,
            until: Instant::now() + MAX_SCAN_TIME,
            separator_due: false,
            unreadable: Unreadable::default(),
        };
        assert!(scan.file(&path, "a.bin").unwrap().is_none());
        assert_eq!(scan.read, BLOCK as u64);
        scan.read = MAX_SCAN_BYTES - 1;
        let halt = scan.file(&path, "a.bin").unwrap();
        fs::remove_file(&path).unwrap();
        assert!(matches!(halt, Some(Halt::Limit(Limit::Bytes))), "{halt:?}");
        assert_eq!(scan.read, MAX_SCAN_BYTES - 1);
    }

    #[test]
    fn read_blocked_paths_are_omitted_with_a_note() {
        let request = Request {
            pattern: "KEY",
            target: "content",
            files: false,
            path: ".",
            file_glob: None,
            limit: 50,
            offset: 0,
            mode: Mode::Content,
            context: 0,
        };
        let hit = |path: &str, line: usize| Hit {
            path: path.into(),
            line,
            content: "KEY".into(),
        };
        let mut found = Found {
            total: 3,
            matches: vec![hit("app/.env", 1), hit("app/main.rs", 2)],
            counts: vec![("app/.ENVRC".into(), 1)],
            ..Found::default()
        };
        let omitted = found.omit_read_blocked(Path::new("/"));
        assert_eq!(omitted, 2);
        assert_eq!(
            request.render(&found, omitted, None).content,
            "{\"total_count\": 3, \"matches\": [{\"path\": \"app/main.rs\", \"line\": 2, \
             \"content\": \"KEY\"}], \"_omitted\": \"2 result(s) omitted because they target \
             credential, token, cache, or secret-bearing environment files.\"}"
        );
    }
}
