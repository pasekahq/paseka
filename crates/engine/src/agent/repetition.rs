// Port: THIRD_PARTY_NOTICES.md#ref-agent
//! Whether a reply cut by the output limit is a repetition loop, which a continuation would
//! only stitch more repeats onto.

use std::collections::HashMap;

use crate::tools::{py_splitlines, py_strip};

/// Shortest fragment, in characters, that is judged at all.
const MIN_FRAGMENT_LENGTH: usize = 400;
/// Characters of one exact-repeat window.
const REPEAT_WINDOW: usize = 60;
/// Fewest repeats of a window or a line that count.
const MIN_REPEAT_COUNT: usize = 5;

/// Whether one line, or one substring of [`REPEAT_WINDOW`] characters, repeats often enough to
/// cover half of `text`. A text under [`MIN_FRAGMENT_LENGTH`] characters never does.
#[cold]
pub(super) fn dominated(text: &str) -> bool {
    let mut starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let length = starts.len();
    if length < MIN_FRAGMENT_LENGTH {
        return false;
    }
    if a_line_dominates(text, length) {
        return true;
    }
    starts.push(text.len());
    let needed = MIN_REPEAT_COUNT.max(length.div_ceil(2 * REPEAT_WINDOW));
    let mut counts: HashMap<&str, usize> = HashMap::new();
    starts
        .iter()
        .zip(&starts[REPEAT_WINDOW..])
        .any(|(&start, &end)| {
            let count = counts.entry(&text[start..end]).or_default();
            *count += 1;
            *count >= needed
        })
}

/// Whether the repeats of one stripped line cover half of the `length` characters of `text`.
fn a_line_dominates(text: &str, length: usize) -> bool {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for line in py_splitlines(text, false).map(py_strip) {
        if !line.is_empty() {
            *counts.entry(line).or_default() += 1;
        }
    }
    counts.iter().any(|(line, &count)| {
        count >= MIN_REPEAT_COUNT && 2 * count * line.chars().count() >= length
    })
}

#[cfg(test)]
mod tests {
    use super::dominated;

    /// `count` different characters in no repeating order.
    fn varied(count: usize) -> String {
        (0..count)
            .map(|i| char::from_u32(0x4e00 + u32::try_from(i).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn a_line_repeated_five_times_over_half_the_text_dominates_it() {
        let line = "The same sentence once more, of fifty characters..";
        assert_eq!(line.len(), 50);
        // Five lines of 50 and their breaks are 255 characters: half of 500 is covered, half of
        // 501 is not. Windows of 60 characters repeat four times only.
        let text = format!("{line}\n").repeat(5);
        assert!(dominated(&format!("{text}{}", varied(245))));
        assert!(!dominated(&format!("{text}{}", varied(246))));
        // Four repeats never count, whatever they cover.
        let four = format!("{}\n", varied(100)).repeat(4);
        assert_eq!(four.chars().count(), 404);
        assert!(!dominated(&four));
    }

    #[test]
    fn a_window_repeated_without_line_breaks_dominates_from_half_the_text_on() {
        let unit = varied(60);
        // 600 characters need 5 windows, 601 need 6.
        assert!(dominated(&format!("{}{}", unit.repeat(5), tail(300))));
        assert!(!dominated(&format!("{}{}", unit.repeat(5), tail(301))));
        assert!(dominated(&format!("{}{}", unit.repeat(6), tail(301))));
    }

    /// `count` characters that share none with [`varied`].
    fn tail(count: usize) -> String {
        (0..count)
            .map(|i| char::from_u32(0x8000 + u32::try_from(i).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn a_text_under_400_characters_or_without_repeats_does_not() {
        assert!(!dominated(&"a".repeat(399)));
        assert!(dominated(&"a".repeat(400)));
        assert!(!dominated(""));
        assert!(!dominated(&varied(5_000)));
        let list: Vec<String> = (0..200).map(|n| format!("- item {n}: done")).collect();
        assert!(!dominated(&list.join("\n")));
    }
}
