//! The dates a document of stage c gives its own lines (ADR-0186 section 5). A document is saved or
//! unpacked long after much of what it tells, so the time of its file is never the time of a line:
//! an entry of a chronicle, a section under a dated heading and an object of a JSON file each have
//! the date written there, and a daily note the day it is named for.

use std::path::Path;

use crate::night::inventory::{WHEN, chat_time, name_period};

const DAY: f64 = 86_400.0;
/// The depth of a separator line `--- mail | 2025-11-03 15:05 | ...`, below every heading.
const SEPARATOR: usize = 7;

/// The time the document `name` gives each line of `text`, `None` for a line it does not date.
/// `saved` is the time of its file: a later date is a plan, not when the line was written.
#[must_use]
pub fn line_dates(text: &str, name: &str, saved: Option<f64>) -> Vec<Option<f64>> {
    let lines: Vec<&str> = text.lines().collect();
    let past = |at: &f64| saved.is_none_or(|saved| *at <= saved + DAY);
    let extension = Path::new(file(name)).extension();
    let json = text.trim_start().starts_with(['{', '['])
        || extension.is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let mut dates = if json {
        objects(&lines, past)
    } else {
        sections(&lines, past)
    };
    if let Some(base) = front_matter(&lines)
        .or_else(|| named_day(name))
        .filter(past)
    {
        for date in &mut dates {
            date.get_or_insert(base);
        }
    }
    dates
}

/// The dates of a text or Markdown: a heading or separator with a date anywhere in it dates what
/// follows up to the next one of its level; a list item, table row or paragraph that starts with a
/// date dates its own lines and those indented under it.
fn sections(lines: &[&str], past: impl Fn(&f64) -> bool) -> Vec<Option<f64>> {
    let mut headings: Vec<(usize, Option<f64>)> = Vec::new();
    let mut entry: Option<(usize, f64)> = None;
    let (mut fenced, mut parted) = (false, false);
    let mut dates = Vec::with_capacity(lines.len());
    for line in lines {
        let text = line.trim();
        let indent = line.len() - line.trim_start().len();
        if text.starts_with("```") {
            fenced = !fenced;
        } else if text.is_empty() {
            parted = true;
        } else if !fenced {
            if let Some(level) = level(text) {
                headings.retain(|(above, _)| *above < level);
                let above = headings.last().and_then(|(_, at)| *at);
                headings.push((level, anywhere(text).filter(&past).or(above)));
                entry = None;
            } else if let Some(at) = date_at(undecorated(text)).filter(&past) {
                entry = Some((indent, at));
            } else if parted || item(text) {
                entry = entry.filter(|(outer, _)| indent > *outer);
            }
            parted = false;
        }
        let section = headings.last().and_then(|(_, at)| *at);
        dates.push(entry.map(|(_, at)| at).or(section));
    }
    dates
}

/// The dates of a JSON text written over many lines, or of one object per line: an object with a
/// time of its own ([`WHEN`]) dates its lines, those of the objects in it without one included. The
/// text may be a part of a longer one.
fn objects(lines: &[&str], past: impl Fn(&f64) -> bool) -> Vec<Option<f64>> {
    let mut dates: Vec<Option<f64>> = vec![None; lines.len()];
    let mut open: Vec<(usize, Option<f64>)> = Vec::new();
    let close = |dates: &mut [Option<f64>], (from, at): (usize, Option<f64>)| {
        if let Some(at) = at {
            for date in &mut dates[from..] {
                date.get_or_insert(at);
            }
        }
    };
    for (n, line) in lines.iter().enumerate() {
        let text = line.trim();
        if let Some(at) = row_time(text).filter(&past) {
            dates[n] = Some(at);
            continue;
        }
        if text.starts_with('}')
            && let Some(object) = open.pop()
        {
            close(&mut dates[..=n], object);
        }
        if text.ends_with('{') {
            open.push((n, None));
        } else if let Some(at) = own_time(text).filter(&past)
            && let Some((_, object)) = open.last_mut()
        {
            object.get_or_insert(at);
        }
    }
    while let Some(object) = open.pop() {
        close(&mut dates, object);
    }
    dates
}

/// The time of the object a whole line is, by its own keys.
fn row_time(line: &str) -> Option<f64> {
    if !line.starts_with('{') || line.len() < 3 {
        return None;
    }
    let line = line.strip_suffix(',').unwrap_or(line);
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(line.as_bytes()).ok()?;
    WHEN.iter()
        .find_map(|key| chat_time(object.get(*key)?.as_str()?))
}

/// The time a line `"date": "2025-05-27",` of an object gives it.
fn own_time(line: &str) -> Option<f64> {
    let (key, value) = line.strip_prefix('"')?.split_once("\":")?;
    let value = value.trim().trim_end_matches(',').trim_matches('"');
    WHEN.contains(&key).then(|| chat_time(value)).flatten()
}

/// The level of a Markdown heading, or of a line `--- text`; `None` for any other line.
fn level(text: &str) -> Option<usize> {
    let rest = text.trim_start_matches('#');
    let marks = text.len() - rest.len();
    if (1..=6).contains(&marks) && rest.starts_with(' ') {
        return Some(marks);
    }
    text.strip_prefix("--- ").map(|_| SEPARATOR)
}

/// Whether `text` starts a list item or a table row.
fn item(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    text.starts_with('|')
        || text.starts_with(['-', '*', '+']) && text[1..].starts_with(' ')
        || rest.len() < text.len() && (rest.starts_with(". ") || rest.starts_with(") "))
}

/// `text` without the marks a dated entry may start with: those of a list item, a table row, a
/// quotation, a bracket or an emphasis.
fn undecorated(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || "-*+•>|[(_`".contains(c))
}

/// The date `text` starts with: `YYYY-MM-DD`, with a time when one follows, `YYYY-MM` for the start
/// of that month, or `DD.MM.YYYY`.
fn date_at(text: &str) -> Option<f64> {
    let ends = |at: usize| !text[at..].starts_with(|c: char| c.is_alphanumeric() && c != 'T');
    if let Some(head) = text.get(..10)
        && ends(10)
    {
        if let Some(at) = chat_time(head) {
            let timed = text.get(..16).and_then(chat_time);
            return timed.or(Some(at));
        }
        let mut parts = head.split('.');
        if let (Some(d), Some(m), Some(y), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            return chat_time(&format!("{y}-{m}-{d}"));
        }
    }
    // `2023-01-0x` is no month, and neither is the year and number of `1984-12-345`.
    let month = text.get(..7)?;
    if !ends(7) || text[7..].starts_with('-') && text[8..].starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    chat_time(&format!("{month}-01"))
}

/// The first date in `text` that is no part of a longer word or name.
fn anywhere(text: &str) -> Option<f64> {
    let mut before = ' ';
    text.char_indices().find_map(|(at, c)| {
        let starts = c.is_ascii_digit() && !before.is_alphanumeric() && !"-.".contains(before);
        before = c;
        starts.then(|| date_at(&text[at..])).flatten()
    })
}

/// The `date` of the front matter `lines` open with.
fn front_matter(lines: &[&str]) -> Option<f64> {
    let mut lines = lines.iter().map(|l| l.trim());
    if lines.next()? != "---" {
        return None;
    }
    lines
        .take_while(|l| *l != "---")
        .find_map(|l| date_at(l.strip_prefix("date:")?.trim().trim_matches('"')))
}

/// The day or month the file `name` is named for: `2023-02-11.md`, `2023-02.md` or
/// `2023-02-11-moving.md`.
fn named_day(name: &str) -> Option<f64> {
    let day =
        |file: &str| chat_time(file.get(..10)?).filter(|_| file[10..].starts_with(['-', '_', ' ']));
    name_period(name)
        .map(|(from, _)| from)
        .or_else(|| day(file(name)))
}

/// The name of the file in `name`, without its folders and the number of a slice or part after it.
fn file(name: &str) -> &str {
    let mut segments = name.rsplit('/');
    let last = segments.next().unwrap_or(name);
    let slice = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    let file = if slice {
        segments.next().unwrap_or(last)
    } else {
        last
    };
    file.split('#').next().unwrap_or(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: f64 = 1_792_497_600.0; // 2026-10-20 12:00

    /// The days the lines of `text` in the file `name` are dated.
    fn days(text: &str, name: &str) -> Vec<String> {
        line_dates(text, name, Some(SAVED))
            .into_iter()
            .map(|at| {
                at.map_or("-".to_owned(), |at| {
                    crate::zone::rfc3339_f64(at)[..10].to_owned()
                })
            })
            .collect()
    }

    #[test]
    fn an_entry_of_a_chronicle_dates_its_own_lines() {
        let text = "Bo, a friend.\n\n## Log\n- **2021-11-29** first day\nmore of it\n  - a detail\n\n  \
                    still it\n- no date\n- **2022-01** a month\n\nA note.\n| 13.02.2023 | a row |\n| - | b |";
        let day = "2021-11-29";
        assert_eq!(
            days(text, "people/bo.md"),
            [
                "-",
                "-",
                "-",
                day,
                day,
                day,
                day,
                day,
                "-",
                "2022-01-01",
                "2022-01-01",
                "-",
                "2023-02-13",
                "-"
            ]
        );
    }

    #[test]
    fn a_dated_heading_dates_its_section_and_the_ones_below() {
        let text = "# Log\nintro\n## 2022-03-18, on the road\none\n### Evening\ntwo\n\
                    ```\n# 2020-01-01\n```\n## Later\nthree\n--- mail:19a | 2025-11-03 15:05 | from Bo\nfour";
        let (road, mail) = ("2022-03-18", "2025-11-03");
        assert_eq!(
            days(text, "log.md"),
            [
                "-", "-", road, road, road, road, road, road, road, "-", "-", mail, mail
            ]
        );
    }

    #[test]
    fn an_object_dates_its_lines() {
        let text = "{\n \"ids\": [\n  \"ev-2025-05-56c0\"\n ],\n \"merges\": [\n  {\n   \"title\": \"Sleep\",\n\
                    \"date\": \"2025-05-27\",\n   \"by\": {\n    \"who\": \"Bo\"\n   }\n  }\n ]\n}";
        let day = "2025-05-27";
        assert_eq!(
            days(text, "a.json"),
            [
                "-", "-", "-", "-", "-", day, day, day, day, day, day, day, "-", "-"
            ]
        );
        let rows = "{\"date\":\"2024-01-02\",\"keep\":1}\n{\"keep\":2}";
        assert_eq!(days(rows, "rows.jsonl"), ["2024-01-02", "-"]);
    }

    #[test]
    fn a_name_or_front_matter_dates_the_rest_and_a_plan_dates_nothing() {
        for name in [
            "d/2022-03-18.md",
            "d/2022-03-18.md/0004",
            "2022-03-18-trip.md",
        ] {
            assert_eq!(
                days("One.\n- 2021-01-02 two", name),
                ["2022-03-18", "2021-01-02"]
            );
        }
        assert_eq!(
            days("---\ndate: 2022-03-18\n---\nOne.", "a.md"),
            ["2022-03-18"; 4]
        );
        assert_eq!(days("- 2027-02-01 the visa ends", "a.md"), ["-"]);
        assert_eq!(days("2022-03-18T09:30 left", "a.md"), ["2022-03-18"]);
        assert_eq!(
            days("1984-12-345 and 10.12.13", "ev-2022-03-03-92e0ff.md"),
            ["-"]
        );
    }
}
