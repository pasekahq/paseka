//! The messages of stage c's transcripts, each cut to a character cap.

/// What a cut message ends with.
pub const CUT_MARK: &str = " [...]";

/// One message of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// The entry's `seq`.
    pub seq: u64,
    /// The item's id.
    pub id: String,
    /// The author.
    pub who: String,
    /// Whether `text` itself begins with the author, as a line of a chat export does.
    pub named: bool,
    /// Unix time of the message, when the source gave one.
    pub at: Option<f64>,
    /// Unix time by which it was written, when it gives none itself: that its document was saved.
    /// The model never sees it, so it is no date of a fact, only the time the fact was observed.
    pub saved: Option<f64>,
    /// The text, cut to the cap and marked when cut.
    pub text: String,
}

impl Message {
    /// When its text was observed: its own time, else the time its document was saved.
    #[must_use]
    pub fn observed(&self) -> Option<f64> {
        self.at.or(self.saved)
    }
}

/// `text` cut to `chars` characters, marked when cut or when the archive cut it already.
#[must_use]
pub fn cut(text: &str, chars: usize, truncated: bool) -> String {
    let text = text.trim();
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}{CUT_MARK}", &text[..at]),
        None if truncated => format!("{text}{CUT_MARK}"),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_marks_long_and_archive_cut_text() {
        assert_eq!(cut("  hello  ", 10, false), "hello");
        assert_eq!(cut("привет мир", 6, false), "привет [...]");
        assert_eq!(cut("short", 10, true), "short [...]");
    }
}
