// Port: THIRD_PARTY_NOTICES.md#ref-agent
//! Documents of `read_file`: the text layer of a PDF through poppler's `pdftotext`, when it is on
//! `PATH`, and for a format nothing here converts the way to read it in `terminal`.
//!
//! A PDF is untrusted input. Its parser runs once per read as a process of its own with an empty
//! environment, under limits of processor time, memory, time and output, and ends at an interrupt.
//! The text is read as a stream, so the engine holds only the lines asked for.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command};
use std::time::Duration;

use super::Interrupt;
use super::read::{Page, page};
use super::web::{Failure, supervise};

/// How a PDF starts.
pub(super) const PDF_MAGIC: &[u8] = b"%PDF-";
/// Longest one conversion runs.
const MAX_TIME: Duration = Duration::from_secs(30);
/// Most bytes of converted text one read goes through.
const MAX_TEXT_BYTES: u64 = 32 * 1024 * 1024;
/// `$0` converts the file `$1` to stdout within 20 s of processor time and 256 MiB of memory; no
/// limit, no conversion.
const CONVERT: &str = "ulimit -c 0 && ulimit -t 20 && ulimit -v 262144 && \
     exec \"$0\" -q -layout -enc UTF-8 -eol unix \"$1\" -";
/// A page with fewer characters counts as one without text.
const EMPTY_PAGE_CHARS: usize = 20;
/// Most ranges of such pages the warning lists.
const MAX_RANGES: usize = 12;

/// The programs of the directories in a `PATH`.
#[derive(Debug, Clone, Default)]
pub(super) struct Programs(pub(super) Option<OsString>);

impl Programs {
    /// The executable file `name` in the first directory that has one.
    fn find(&self, name: &str) -> Option<PathBuf> {
        let executable = |path: &PathBuf| {
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        std::env::split_paths(self.0.as_deref()?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(executable)
    }

    /// The converter of PDF files.
    pub(super) fn pdftotext(&self) -> Option<PathBuf> {
        self.find("pdftotext")
    }

    /// How to read a document of the extension `ext`, lowercase with its dot, that `read_file`
    /// does not convert; `None` for any other file.
    pub(super) fn other_way(&self, ext: &str) -> Option<&'static str> {
        match ext {
            ".docx" | ".xlsx" | ".pptx" | ".odt" | ".ods" | ".odp" | ".epub" => Some(
                "read_file does not convert this format. It is a ZIP archive of XML: in terminal, \
                 list it with `unzip -l <file>` (or python3's zipfile) and read its text with \
                 `unzip -p <file> <part> | sed 's/<[^>]*>/ /g'`. The text is in word/document.xml \
                 (.docx), xl/sharedStrings.xml and xl/worksheets/*.xml (.xlsx), ppt/slides/*.xml \
                 (.pptx), content.xml (.odt, .ods, .odp) or the .xhtml files (.epub).",
            ),
            ".doc" | ".xls" | ".ppt" if self.find("libreoffice").is_some() => Some(
                "read_file does not convert this format. In terminal, `libreoffice --headless \
                 --convert-to <docx, xlsx or pptx> --outdir <new directory> <file>` makes a ZIP \
                 archive of XML of it, whose text `unzip -p` reads; it needs the LibreOffice part \
                 for the format (Writer, Calc or Impress).",
            ),
            ".doc" | ".xls" | ".ppt" => Some(
                "read_file does not convert this format and LibreOffice, which does, is not \
                 installed. Install it, or ask for the document as a .docx, .xlsx, .pptx or text \
                 file.",
            ),
            _ => None,
        }
    }
}

/// What a PDF gets without `pdftotext`.
pub(super) const NO_PDFTOTEXT: &str = "To read its text, install pdftotext (`sudo apt-get install \
     poppler-utils`): read_file then converts PDF files itself. Without root, use the Python \
     package pypdf in terminal: `python3 -m venv /tmp/pdf && /tmp/pdf/bin/pip install pypdf`, then \
     `/tmp/pdf/bin/python -c \"import pypdf, sys; [print(p.extract_text()) for p in \
     pypdf.PdfReader(sys.argv[1]).pages]\" <file>`.";

/// The lines of a converted PDF asked for and what the rest of it holds.
pub(super) struct Converted {
    pub(super) page: Page,
    /// The pages without text and a text cut at its limit, when there is any of the two.
    pub(super) warning: Option<String>,
}

/// Lines `offset..=end_line` of the text of the PDF at the absolute path `file`, converted by
/// `pdftotext`. Each page starts with a line that names its number.
///
/// # Errors
/// Why there is no text, and what to do instead.
pub(super) fn pdf(
    pdftotext: &Path,
    file: &Path,
    (offset, end_line): (usize, usize),
    interrupt: &Interrupt,
) -> Result<Converted, String> {
    let mut command = Command::new("/bin/sh");
    command.args([OsStr::new("-c"), OsStr::new(CONVERT)]);
    command.args([pdftotext, file]);
    let read = move |stdout: ChildStdout| -> io::Result<(Page, Marks, bool)> {
        let mut pages = Pages::new(stdout);
        let page = page(&mut pages, offset, end_line)?;
        Ok((page, pages.marks, pages.source.get_ref().limit() == 0))
    };
    let ((page, marks, cut), status) =
        supervise(&mut command, String::new(), MAX_TIME, interrupt, read).map_err(|e| match e {
            Failure::Interrupted => "Interrupted".to_owned(),
            Failure::TimedOut(after) => format!(
                "pdftotext did not finish within {} s. Convert a part of the file in terminal: \
                 `pdftotext -layout -f <first page> -l <last page> <file> -`.",
                after.as_secs()
            ),
            Failure::Io(e) => format!("pdftotext did not run: {e}"),
        })?;
    // Cut text ends the program with a broken pipe.
    if !cut && !status.success() {
        return Err(match status.code() {
            Some(1 | 3) => "pdftotext cannot read this PDF: it is damaged, needs a password \
                            (`pdftotext -upw <password> <file> -` in terminal) or takes more than \
                            256 MiB of memory."
                .into(),
            _ => format!(
                "pdftotext ended with {status} on this PDF; it may take 20 s of processor time \
                 and 256 MiB of memory. Convert a part of the file in terminal: `pdftotext \
                 -layout -f <first page> -l <last page> <file> -`."
            ),
        });
    }
    if marks.text == 0 {
        return Err(format!(
            "This PDF has no text layer: none of its {} page(s) has any text, so they are probably \
             scanned images. {OCR}",
            marks.page
        ));
    }
    Ok(Converted {
        page,
        warning: marks.warning(cut),
    })
}

/// How to read pages that are images.
const OCR: &str = "Render the pages you need in terminal with `pdftoppm -jpeg -r 150 -f <first> -l \
     <last> <file> <prefix>` and read them with an OCR program if one is installed, such as \
     tesseract, or ask for photos of them.";

/// The output of `pdftotext`, whose pages end with a form feed, as lines with a heading before
/// each page.
struct Pages<R> {
    source: BufReader<io::Take<R>>,
    marks: Marks,
    /// Bytes of [`Marks::out`] already read.
    taken: usize,
}

/// The pages seen so far and the text not read yet.
#[derive(Default)]
struct Marks {
    out: Vec<u8>,
    page: usize,
    /// The heading of page `page` is written and its end is not.
    open: bool,
    last: u8,
    /// Characters of the open page and of all pages, white space left out.
    chars: usize,
    text: usize,
    /// Pages without text, and their first ranges.
    empty: usize,
    ranges: Vec<(usize, usize)>,
}

impl<R: Read> Pages<R> {
    fn new(source: R) -> Self {
        Self {
            source: BufReader::new(source.take(MAX_TEXT_BYTES)),
            marks: Marks::default(),
            taken: 0,
        }
    }
}

impl<R: Read> Read for Pages<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.taken == self.marks.out.len() {
            self.marks.out.clear();
            self.taken = 0;
            let bytes = self.source.fill_buf()?;
            if bytes.is_empty() {
                return Ok(0);
            }
            let read = bytes.len();
            for &byte in bytes {
                self.marks.push(byte);
            }
            self.source.consume(read);
        }
        let read = (&self.marks.out[self.taken..]).read(buf)?;
        self.taken += read;
        Ok(read)
    }
}

impl Marks {
    fn push(&mut self, byte: u8) {
        if !self.open {
            self.open = true;
            self.page += 1;
            self.chars = 0;
            self.out
                .extend_from_slice(format!("--- page {} ---\n", self.page).as_bytes());
        }
        if byte == b'\x0c' {
            self.end_page();
            return;
        }
        // The continuation bytes of a character do not count.
        if !byte.is_ascii_whitespace() && byte & 0xc0 != 0x80 {
            self.chars += 1;
            self.text += 1;
        }
        self.last = byte;
        self.out.push(byte);
    }

    fn end_page(&mut self) {
        self.open = false;
        if self.chars == 0 {
            self.out.extend_from_slice(b"(no text on this page)\n");
        } else if self.last != b'\n' {
            self.out.push(b'\n');
        }
        if self.chars >= EMPTY_PAGE_CHARS {
            return;
        }
        self.empty += 1;
        let listed = self.ranges.len();
        match self.ranges.last_mut() {
            Some((_, last)) if *last + 1 == self.page => *last = self.page,
            _ if listed <= MAX_RANGES => self.ranges.push((self.page, self.page)),
            _ => {}
        }
    }

    fn warning(&self, cut: bool) -> Option<String> {
        let mut text = String::new();
        if self.empty > 0 {
            let listed: Vec<String> = self
                .ranges
                .iter()
                .take(MAX_RANGES)
                .map(|&(first, last)| match last - first {
                    0 => first.to_string(),
                    _ => format!("{first}-{last}"),
                })
                .collect();
            let more = if self.ranges.len() > MAX_RANGES {
                ", …"
            } else {
                ""
            };
            let _ = write!(
                text,
                "EXTRACTION COVERAGE WARNING: {} of {} pages have little or no text: {}{more}. \
                 They are probably scanned images, whose content is MISSING here. {OCR}",
                self.empty,
                self.page,
                listed.join(", ")
            );
        }
        if cut {
            let _ = write!(
                text,
                "{}The text is cut after {} MiB, in page {}; the rest of the document is missing.",
                if text.is_empty() { "" } else { " " },
                MAX_TEXT_BYTES / (1024 * 1024),
                self.page
            );
        }
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::super::read::ReadFile;
    use super::super::redact::Redactor;
    use super::super::tracker::Shared;
    use super::super::{Context, Interrupt, Tool as _};
    use super::Programs;

    /// A directory with `a.pdf`, `empty` and `bin`, whose `pdftotext` is a script; removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str, script: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("paseka-document-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::create_dir(dir.join("empty")).unwrap();
            fs::write(dir.join("a.pdf"), "%PDF-1.4\n\0").unwrap();
            let program = dir.join("bin/pdftotext");
            fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            Self(dir)
        }

        /// `read_file` with the programs of the directory `programs`.
        fn tool(&self, programs: &str) -> ReadFile {
            ReadFile {
                redactor: Redactor { enabled: false },
                tracker: Shared::default(),
                programs: Programs(Some(self.0.join(programs).into())),
            }
        }

        /// The body of a `read_file` of `input`, and whether it is an error.
        fn read(&self, programs: &str, input: &Value) -> (Value, bool) {
            let ctx = Context {
                cwd: &self.0,
                interrupt: &Interrupt::new(),
            };
            let out = self.tool(programs).run(input.as_object().unwrap(), ctx);
            (serde_json::from_str(&out.content).unwrap(), out.is_error)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const FIVE_PAGES: &str =
        r"printf 'Invoice 42\nTotal due   84.20 EUR\n\f\f\f3\n\fThe last page has text again\f'";

    #[test]
    fn a_pdf_is_read_page_by_page_and_names_the_pages_without_text() {
        let dir = Dir::new("pages", FIVE_PAGES);
        let (body, is_error) = dir.read("bin", &json!({"path": "a.pdf"}));
        assert!(!is_error, "{body}");
        assert_eq!(
            body["content"],
            "1|--- page 1 ---\n2|Invoice 42\n3|Total due   84.20 EUR\n4|--- page 2 ---\n\
             5|(no text on this page)\n6|--- page 3 ---\n7|(no text on this page)\n\
             8|--- page 4 ---\n9|3\n10|--- page 5 ---\n11|The last page has text again\n12|"
        );
        assert_eq!(body["total_lines"], 11);
        let coverage = body["_coverage"].as_str().unwrap();
        assert!(
            coverage.starts_with(
                "EXTRACTION COVERAGE WARNING: 3 of 5 pages have little or no text: 2-4. "
            ),
            "{coverage}"
        );
    }

    #[test]
    fn a_part_of_a_pdf_keeps_the_line_numbers_and_the_warning() {
        let dir = Dir::new("part", FIVE_PAGES);
        let (body, _) = dir.read("bin", &json!({"path": "a.pdf", "offset": 3, "limit": 2}));
        assert_eq!(
            body["content"],
            "3|Total due   84.20 EUR\n4|--- page 2 ---\n5|"
        );
        assert_eq!(body["truncated"], true);
        assert_eq!(
            body["hint"],
            "Use offset=5 to continue reading (showing 3-4 of 11 lines)"
        );
        assert!(body["_coverage"].as_str().unwrap().contains(": 2-4. "));
    }

    #[test]
    fn a_full_text_layer_gets_no_warning() {
        let dir = Dir::new("full", r"printf 'More than twenty characters\n\f'");
        let (body, _) = dir.read("bin", &json!({"path": "a.pdf"}));
        assert_eq!(body.get("_coverage"), None, "{body}");
    }

    #[test]
    fn the_converter_runs_under_limits_without_the_environment() {
        let dir = Dir::new(
            "limits",
            r#"echo "cpu $(ulimit -t) memory $(ulimit -v) core $(ulimit -c) home ${HOME-none}"; echo "$@""#,
        );
        let (body, _) = dir.read("bin", &json!({"path": "a.pdf"}));
        let content = body["content"].as_str().unwrap();
        assert!(
            content.contains("2|cpu 20 memory 262144 core 0 home none\n"),
            "{content}"
        );
        let file = fs::canonicalize(dir.0.join("a.pdf")).unwrap();
        let args = format!("3|-q -layout -enc UTF-8 -eol unix {} -\n", file.display());
        assert!(content.contains(&args), "{content}");
    }

    #[test]
    fn a_text_without_an_end_is_cut() {
        let dir = Dir::new("endless", "exec /usr/bin/yes 'a line of some text'");
        let (body, is_error) = dir.read("bin", &json!({"path": "a.pdf", "limit": 1}));
        assert!(!is_error, "{body}");
        assert_eq!(body["content"], "1|--- page 1 ---\n2|");
        assert_eq!(
            body["_coverage"],
            "The text is cut after 32 MiB, in page 1; the rest of the document is missing."
        );
    }

    #[test]
    fn a_pdf_without_any_text_or_that_fails_is_an_error_with_a_way_on() {
        for (name, script, texts) in [
            (
                "scan",
                r"printf '\f\f'",
                ["none of its 2 page(s) has any text", "pdftoppm -jpeg"],
            ),
            (
                "damaged",
                "echo half; exit 1",
                ["damaged, needs a password", "pdftotext -upw"],
            ),
            (
                "killed",
                "kill -KILL $$",
                ["signal: 9", "pdftotext -layout -f <first page>"],
            ),
        ] {
            let dir = Dir::new(name, script);
            let (body, is_error) = dir.read("bin", &json!({"path": "a.pdf"}));
            assert!(is_error, "{name}: {body}");
            let error = body["error"].as_str().unwrap();
            for text in texts {
                assert!(error.contains(text), "{name}: {error}");
            }
        }
    }

    #[test]
    fn without_the_converter_nothing_promises_it_and_the_error_names_another_way() {
        let dir = Dir::new("none", FIVE_PAGES);
        let described = |programs| dir.tool(programs).definition().description;
        assert!(described("bin").contains("PDF files are read as text"));
        assert!(!described("empty").contains("PDF"));
        for programs in ["bin", "empty"] {
            for promise in ["anydoc", "auto-extracted", "auto-installed"] {
                assert!(!described(programs).contains(promise), "{promise}");
            }
        }
        let (body, is_error) = dir.read("empty", &json!({"path": "a.pdf"}));
        assert!(is_error);
        let error = body["error"].as_str().unwrap();
        for text in ["Binary file (PDF document", "poppler-utils", "pypdf"] {
            assert!(error.contains(text), "{error}");
        }
    }

    #[test]
    fn a_pdf_refused_without_the_converter_is_read_once_it_is_installed() {
        let dir = Dir::new("installed", FIVE_PAGES);
        let tool = dir.tool("later");
        let ctx = Context {
            cwd: &dir.0,
            interrupt: &Interrupt::new(),
        };
        let input = json!({"path": "a.pdf"});
        assert!(tool.run(input.as_object().unwrap(), ctx).is_error);
        fs::rename(dir.0.join("bin"), dir.0.join("later")).unwrap();
        let out = tool.run(input.as_object().unwrap(), ctx);
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains("Invoice 42"), "{out:?}");
    }

    #[test]
    fn a_document_nothing_converts_names_the_way_to_read_it() {
        let dir = Dir::new("office", FIVE_PAGES);
        fs::write(dir.0.join("book.epub"), "PK\x03\x04\0").unwrap();
        for (file, text) in [
            ("letter.docx", "word/document.xml"),
            ("sums.xlsx", "xl/sharedStrings.xml"),
            ("talk.odp", "content.xml"),
            ("book.epub", ".xhtml"),
            ("old.doc", "LibreOffice, which does, is not installed"),
        ] {
            let (body, is_error) = dir.read("empty", &json!({ "path": file }));
            assert!(is_error);
            assert!(body["error"].as_str().unwrap().contains(text), "{body}");
        }
        let libreoffice = dir.0.join("bin/libreoffice");
        fs::copy(dir.0.join("bin/pdftotext"), libreoffice).unwrap();
        let (body, _) = dir.read("bin", &json!({"path": "old.doc"}));
        assert!(body["error"].as_str().unwrap().contains("--convert-to"));
    }
}
