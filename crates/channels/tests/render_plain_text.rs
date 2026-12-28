//! Ordinary text that looks like markup, and code cut between messages: where the renderer differs
//! from the reference on purpose (ADR-0019, item 4).

use paseka_channels::render::{split_message, strip_markdown_v2, to_markdown_v2};

/// `MarkdownV2` text with its escapes removed and its markup kept.
fn unescaped(md: &str) -> String {
    let mut out = String::new();
    let mut chars = md.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' {
            chars.next().expect("escape has a character")
        } else {
            c
        });
    }
    out
}

#[test]
fn operators_arrive_as_written() {
    for text in [
        "5*3*2 = 30",
        "5 * 3 * 2 = 30",
        "5*3 * 2 = 30",
        "2**10 = 1024 and 2**20 = 1048576",
        "2 ** 10 and 2 ** 20",
        "a || b || c",
        "a||b||c",
        "|| b || c",
        "a~~b~~c",
        "x*2 and (y*3)",
        "(5+3)*2*4 = 64",
        "!a||!b||!c",
        "hotel 5* and hotel 4*",
        "delete *.txt and *.md",
        "f(*args, **kwargs)",
        "* item",
    ] {
        let md = to_markdown_v2(text);
        assert_eq!(unescaped(&md), text, "{md:?}");
        for c in ['*', '|', '~'] {
            let (all, escaped) = (md.matches(c).count(), md.matches(&format!("\\{c}")).count());
            assert_eq!(all, escaped, "{md:?} has a bare {c}");
        }
        assert_eq!(strip_markdown_v2(&md), text, "plain of {md:?}");
    }
}

#[test]
fn emphasis_beside_operators_stays_emphasis() {
    for (text, md) in [
        ("**bold**, *it*, ~~s~~, ||sp||", "*bold*, _it_, ~s~, ||sp||"),
        ("2**10 is **big**", "2\\*\\*10 is *big*"),
        ("5*3 (*exact*)", "5\\*3 \\(_exact_\\)"),
        ("a || b, ||sp||", "a \\|\\| b, ||sp||"),
        ("**API**s and un**done**", "*API*s and un*done*"),
        ("**Note: **text", "*Note:* text"),
        ("(**a**)", "\\(*a*\\)"),
        ("_**a**_ and __~~b~~__", "\\_*a*\\_ and \\_\\_~b~\\_\\_"),
        ("* item *it*", "\\* item _it_"),
        ("(a)*b* c", "\\(a\\)_b_ c"),
        ("这是**重点**内容", "这是*重点*内容"),
        ("зам**о**к", "зам*о*к"),
    ] {
        assert_eq!(to_markdown_v2(text), md, "{text:?}");
    }
    assert_eq!(
        to_markdown_v2("# 2**10 and 2**20"),
        "*2\\*\\*10 and 2\\*\\*20*"
    );
    assert_eq!(to_markdown_v2("# A **b** c"), "*A b c*");
}

#[test]
fn a_cell_of_an_operator_alone_heads_its_row_in_bold() {
    assert_eq!(
        to_markdown_v2("| Op | Is |\n|---|---|\n| * | times |"),
        "*\\**\n• Is: times"
    );
}

#[test]
fn an_escaped_pipe_belongs_to_its_table_cell() {
    let table = |rows: &str| to_markdown_v2(&format!("| Task | Command |\n|---|---|\n{rows}"));
    let first = table("| count | `ls \\| wc -l` |\n| list | `ls` |");
    assert_eq!(
        first,
        "*count*\n• Command: `ls | wc -l`\n\n*list*\n• Command: `ls`"
    );
    let later = table("| list | `ls` |\n| either | a \\|\\| b \\|");
    assert_eq!(
        later,
        "*list*\n• Command: `ls`\n\n*either*\n• Command: a \\|\\| b \\|"
    );
}

/// The code of a block sent in several messages, joined at the cuts.
fn joined_code(content: &str, limit: usize) -> (usize, String) {
    let chunks = split_message(content, limit);
    let mut code = String::new();
    for chunk in &chunks {
        assert!(chunk.chars().count() <= limit, "{chunk:?}");
        let body = chunk.split_once("```py\n").expect("opened").1;
        let body = body.rsplit_once("\n```").expect("closed").0;
        if !code.is_empty() {
            code.push('\n');
        }
        code.push_str(body);
    }
    (chunks.len(), code)
}

#[test]
fn a_code_block_cut_between_messages_keeps_every_indent_and_blank_line() {
    let functions: Vec<String> = (0..40)
        .map(|i| format!("def f{i}():\n    if x:\n        return {i}\n\n\n"))
        .collect();
    let code = format!("{}end", functions.concat());
    // Different lengths put the cuts at different lines, the indented and the blank ones too.
    for limit in 60..120 {
        let (parts, joined) = joined_code(&format!("```py\n{code}\n```"), limit);
        assert!(parts > 1);
        assert_eq!(joined, code, "limit {limit}");
    }
}

#[test]
fn a_long_line_is_not_parted_from_its_indent() {
    let long = "A".repeat(150);
    for lines in 0..40 {
        let before = "k: v\n".repeat(lines);
        let chunks = split_message(&format!("```yaml\n{before}        {long}\n```"), 100);
        let whole = |c: &String| c.contains("\n        AAAA");
        assert_eq!(chunks.iter().filter(|c| whole(c)).count(), 1, "{chunks:?}");
        for chunk in &chunks {
            assert!(chunk.contains("k: v") || chunk.contains('A'), "{chunks:?}");
        }
    }
    // The short line before the long one is not cut at its last space.
    let chunks = split_message(&format!("```py\nKEY = 1\n{long}\n```"), 100);
    assert_eq!(chunks[0], "```py\nKEY = 1\n``` (1/3)", "{chunks:?}");
    assert_eq!(chunks.len(), 3);
}

/// Telegram gets the fallback without a parse mode, so no markup may show and no text may go.
#[test]
fn the_plain_fallback_drops_markup_and_keeps_text() {
    for (text, plain) in [
        ("**Note: **text", "Note: text"),
        ("зам**о**к", "замок"),
        ("**5** and *.txt", "5 and *.txt"),
        ("run `a*b*c`", "run `a*b*c`"),
    ] {
        assert_eq!(strip_markdown_v2(&to_markdown_v2(text)), plain, "{text:?}");
    }
}
