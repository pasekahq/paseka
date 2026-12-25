//! Amounts (ADR-0147 section 3): an integer in thousandths of the kind's unit, read from decimal
//! text or a JSON number's decimal text, never through a float. `30` push-ups are 30000, `5.2` km
//! are 5200.

use serde_json::{Value, json};

/// Thousandths in one unit.
pub const SCALE: i64 = 1000;

/// The largest amount taken, in units (a day of steps is far below it).
const MAX_UNITS: i64 = 1_000_000_000;

/// The decimal text of an amount given as text or a JSON number.
pub fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The thousandths of a positive decimal text: `30`, `5.2`, `5,2`, `10 000`; a comma followed by
/// exactly three digits is refused as ambiguous (`10,000`).
///
/// # Errors
/// Not a number, zero or negative, more than three decimals, or too large.
pub fn parse(text: &str) -> Result<i64, String> {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}' | '_'))
        .collect();
    if cleaned.is_empty() {
        return Err("an amount is a number such as 30 or 5.2".to_owned());
    }
    if cleaned.starts_with('-') {
        return Err(format!("amount {text:?} is negative; an amount is above 0"));
    }
    let cleaned = cleaned.strip_prefix('+').unwrap_or(&cleaned);
    if cleaned.matches(['.', ',']).count() > 1 {
        return Err(format!("amount {text:?} has more than one decimal mark"));
    }
    let (whole, frac) = match cleaned.split_once(['.', ',']) {
        Some((w, f)) => (w, f),
        None => (cleaned, ""),
    };
    if cleaned.contains(',') && frac.len() == 3 {
        return Err(format!(
            "amount {text:?} is ambiguous: write 10000 for ten thousand or 10.5 for a fraction"
        ));
    }
    if frac.len() > 3 {
        return Err(format!("amount {text:?} has more than three decimals"));
    }
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !digits(whole) || !digits(frac) {
        return Err(format!("amount {text:?} is not a number such as 30 or 5.2"));
    }
    if whole.len() > 10 {
        return Err(format!("amount {text:?} is too large"));
    }
    let units: i64 = if whole.is_empty() {
        0
    } else {
        whole
            .parse()
            .map_err(|_| format!("amount {text:?} is too large"))?
    };
    if units > MAX_UNITS {
        return Err(format!("amount {text:?} is too large"));
    }
    let mut part = String::from(frac);
    while part.len() < 3 {
        part.push('0');
    }
    let thousandths: i64 = part.parse().unwrap_or(0);
    let milli = units * SCALE + thousandths;
    if milli == 0 {
        return Err("an amount is above 0".to_owned());
    }
    Ok(milli)
}

/// `text` with the thousands spaces of its numbers taken out (`10 000` is `10000`, also with a
/// no-break space): one to three digits, then groups of exactly three.
pub fn groups_joined(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    // The digits of the number so far; none inside a fraction.
    let mut digits = Some(0_usize);
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let group = chars.get(i + 1..i + 4).filter(|next| {
            matches!(c, ' ' | '\u{a0}' | '\u{202f}')
                && matches!(digits, Some(1..=3))
                && next.iter().all(char::is_ascii_digit)
                && !chars.get(i + 4).is_some_and(char::is_ascii_digit)
        });
        if let Some(next) = group {
            out.extend(next);
            digits = Some(3);
            i += 4;
            continue;
        }
        digits = match c {
            '0'..='9' => digits.map(|n| n + 1),
            '.' | ',' if digits != Some(0) => None,
            _ => Some(0),
        };
        out.push(c);
        i += 1;
    }
    out
}

/// The thousandths of an amount given as text or a JSON number.
///
/// # Errors
/// Not text or a number, or the refusals of [`parse`].
pub fn parse_value(value: &Value) -> Result<i64, String> {
    let text = text_of(value).ok_or("an amount is a number or decimal text such as \"5.2\"")?;
    parse(&text)
}

/// The exact decimal text of thousandths: `30`, `5.2`, `0.125`.
pub fn exact(milli: i64) -> String {
    let sign = if milli < 0 { "-" } else { "" };
    let abs = milli.unsigned_abs();
    let scale = SCALE.unsigned_abs();
    let (units, rest) = (abs / scale, abs % scale);
    if rest == 0 {
        return format!("{sign}{units}");
    }
    let frac = format!("{rest:03}");
    format!("{sign}{units}.{}", frac.trim_end_matches('0'))
}

/// Thousandths as a JSON number: an integer when whole, else its exact decimal.
pub fn number(milli: i64) -> Value {
    if milli % SCALE == 0 {
        return json!(milli / SCALE);
    }
    exact(milli)
        .parse::<f64>()
        .map_or(Value::Null, |f| json!(f))
}

/// Thousandths as the owner reads them: `10 000`, `5,2` in Russian; `10,000`, `5.2` in English.
pub fn shown(milli: i64, ru: bool) -> String {
    let text = exact(milli);
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (text.as_str(), None),
    };
    let sep = if ru { '\u{a0}' } else { ',' };
    let digits: Vec<char> = whole.chars().collect();
    let mut grouped = String::new();
    for (i, c) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) && digits.len() > 4 {
            grouped.push(sep);
        }
        grouped.push(*c);
    }
    match frac {
        Some(f) => format!("{grouped}{}{f}", if ru { ',' } else { '.' }),
        None => grouped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact_thousandths() {
        assert_eq!(parse("30"), Ok(30_000));
        assert_eq!(parse("5.2"), Ok(5200));
        assert_eq!(parse("5,2"), Ok(5200));
        assert_eq!(parse("0.125"), Ok(125));
        assert_eq!(parse("10 000"), Ok(10_000_000));
        assert_eq!(parse_value(&json!(12.5)), Ok(12_500));
        assert_eq!(parse_value(&json!(8000)), Ok(8_000_000));
        for bad in ["", "0", "-5", "1.2345", "10,000", "abc", "1.2.3", "."] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse_value(&json!(true)).is_err());
    }

    #[test]
    fn only_thousands_groups_are_joined() {
        assert_eq!(groups_joined("10 000"), "10000");
        assert_eq!(
            groups_joined("1\u{a0}200\u{202f}300 steps"),
            "1200300 steps"
        );
        assert_eq!(groups_joined("12 500,5 m"), "12500,5 m");
        for apart in [
            "3 12", "1234 567", "12.5 100", "1, 200", "10 0000", "3 x 120",
        ] {
            assert_eq!(groups_joined(apart), apart);
        }
    }

    #[test]
    fn amounts_read_back() {
        assert_eq!(exact(30_000), "30");
        assert_eq!(exact(5200), "5.2");
        assert_eq!(exact(125), "0.125");
        assert_eq!(number(30_000), json!(30));
        assert_eq!(number(5200), json!(5.2));
        assert_eq!(shown(10_000_000, true), "10\u{a0}000");
        assert_eq!(shown(10_000_000, false), "10,000");
        assert_eq!(shown(5200, true), "5,2");
        assert_eq!(shown(1_500_000, true), "1500");
    }
}
