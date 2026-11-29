//! restic's exclude patterns (ADR-0118 section 4.3): `*`, `?` and `[...]` within a name, `**`
//! across names, `\` escaping the next character; an absolute pattern that matches the leading
//! names of a path excludes the path, so a matched directory excludes its tree.

use std::path::{Component, Path};

/// `path` as a restic pattern matching only itself.
pub fn escape(path: &Path) -> String {
    let mut out = String::new();
    for c in path.to_string_lossy().chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Whether the absolute `pattern` excludes the absolute `path`.
pub fn excludes(pattern: &str, path: &Path) -> bool {
    let parts: Vec<Vec<char>> = pattern
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(|p| p.chars().collect())
        .collect();
    let names: Vec<Vec<char>> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().chars().collect()),
            _ => None,
        })
        .collect();
    !parts.is_empty() && leading(&parts, &names)
}

/// Whether `parts` match the leading names of `names`.
fn leading(parts: &[Vec<char>], names: &[Vec<char>]) -> bool {
    let Some((first, rest)) = parts.split_first() else {
        return true;
    };
    if first.as_slice() == ['*', '*'] {
        return (0..=names.len()).any(|skip| leading(rest, &names[skip..]));
    }
    names
        .split_first()
        .is_some_and(|(name, more)| glob(first, name) && leading(rest, more))
}

/// One name against one part of a pattern.
fn glob(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| glob(rest, &name[skip..])),
        Some(('?', rest)) => !name.is_empty() && glob(rest, &name[1..]),
        Some(('[', rest)) => name.split_first().is_some_and(|(&c, more)| {
            class(rest, c).is_some_and(|(hit, after)| hit && glob(after, more))
        }),
        Some(('\\', rest)) if !rest.is_empty() => {
            name.first() == Some(&rest[0]) && glob(&rest[1..], &name[1..])
        }
        Some((c, rest)) => name.first() == Some(c) && glob(rest, &name[1..]),
    }
}

/// Whether `c` is in the class after its `[`, and the pattern after its `]`; none when the class
/// is malformed.
fn class(pattern: &[char], c: char) -> Option<(bool, &[char])> {
    let (negated, mut rest) = match pattern.split_first() {
        Some(('^', more)) => (true, more),
        _ => (false, pattern),
    };
    let mut hit = false;
    let mut empty = true;
    loop {
        let (&first, more) = rest.split_first()?;
        if first == ']' && !empty {
            return Some((hit != negated, more));
        }
        let (lo, more) = literal(first, more)?;
        let (hi, more) = match more.split_first() {
            Some(('-', after)) => {
                let (&h, after) = after.split_first()?;
                literal(h, after)?
            }
            _ => (lo, more),
        };
        hit |= lo <= c && c <= hi;
        empty = false;
        rest = more;
    }
}

/// One character of a class, `\` escaping the next.
fn literal(c: char, rest: &[char]) -> Option<(char, &[char])> {
    if c == '\\' {
        rest.split_first().map(|(&e, more)| (e, more))
    } else {
        Some((c, rest))
    }
}
