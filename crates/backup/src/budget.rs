//! The night's budget (ADR-0176): what each direct `restic backup` of a run added and how long the
//! run took, against `[budget]`; a night over it is a warning to the owner inbox, never a failure.

use serde_json::{Value, json};

use crate::config::Budget;
use crate::copy::MIB;
use crate::escape_controls;

/// How many paths a warning names.
pub const TOP: usize = 5;

/// What one direct `restic backup` of the run added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Night {
    /// The repository's name.
    pub repository: String,
    /// The new snapshot's id.
    pub snapshot: String,
    /// The summary's `data_added_packed`, else its `data_added` (restic 0.16), in bytes.
    pub added: Option<u64>,
    /// The summary's `files_new`.
    pub files_new: Option<u64>,
    /// The paths that added most, largest first, at most [`TOP`]: bytes per path of the run's list.
    pub top: Vec<(String, u64)>,
}

/// A night over budget: its lines, and the C1 event's id and payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    /// One `warning: budget over: ...` line per limit and repository.
    pub lines: Vec<String>,
    /// `backup:budget:<snapshot>` or `backup:budget:run-<start>`.
    pub id: String,
    /// The JSON object of section 4.
    pub payload: String,
}

/// One limit a night went over.
struct Over<'n> {
    limit: &'static str,
    value: u64,
    budget: u64,
    unit: &'static str,
    night: Option<&'n Night>,
}

/// The warning of a run of `host` that started at `start` (Unix seconds) and took `seconds`,
/// whose direct backups added `nights`; none within every limit of `budget`.
pub fn warning(
    budget: &Budget,
    host: &str,
    nights: &[Night],
    seconds: u64,
    start: u64,
) -> Option<Warning> {
    let mut overs = Vec::new();
    for night in nights {
        if let (Some(max), Some(bytes)) = (budget.max_added_packed, night.added)
            && bytes > max.saturating_mul(MIB)
        {
            overs.push(Over {
                limit: "max_added_packed",
                value: bytes.div_ceil(MIB),
                budget: max,
                unit: "MiB",
                night: Some(night),
            });
        }
        if let (Some(max), Some(files)) = (budget.max_files_new, night.files_new)
            && files > max
        {
            overs.push(Over {
                limit: "max_files_new",
                value: files,
                budget: max,
                unit: "files",
                night: Some(night),
            });
        }
    }
    if let Some(max) = budget
        .max_duration
        .as_deref()
        .and_then(crate::config::duration_seconds)
        && seconds > max
    {
        overs.push(Over {
            limit: "max_duration",
            value: seconds,
            budget: max,
            unit: "s",
            night: None,
        });
    }
    let first = overs.first()?;
    let id = match first.night {
        Some(night) => format!(
            "backup:budget:{}",
            night
                .snapshot
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(16)
                .collect::<String>()
        ),
        None => format!("backup:budget:run-{start}"),
    };
    let top = top_of(first, nights);
    let lines = overs
        .iter()
        .map(|over| line(over, top_of(over, nights)))
        .collect();
    let payload = json!({
        "source": "backup",
        "host": host,
        "over": overs.iter().map(|over| json!({
            "limit": over.limit,
            "value": over.value,
            "budget": over.budget,
            "unit": over.unit,
            "repository": over.night.map(|n| n.repository.as_str()),
        })).collect::<Vec<Value>>(),
        "top": top.iter().map(|(path, bytes)| json!({
            "path": path,
            "added_mib": mib(*bytes),
        })).collect::<Vec<Value>>(),
    });
    Some(Warning {
        lines,
        id,
        payload: payload.to_string(),
    })
}

/// The paths that added most in the backup `over` is about, else in the run's first backup.
fn top_of<'n>(over: &Over<'n>, nights: &'n [Night]) -> &'n [(String, u64)] {
    over.night
        .or(nights.first())
        .map_or(&[], |n| n.top.as_slice())
}

/// `warning: budget over: <limit> <value> <unit> above <budget> <unit> (<repository>); most
/// added: <path> <n> MiB, ...`.
fn line(over: &Over<'_>, top: &[(String, u64)]) -> String {
    let repository = over
        .night
        .map(|n| format!(" ({})", n.repository))
        .unwrap_or_default();
    let most = if top.is_empty() {
        String::new()
    } else {
        format!(
            "; most added: {}",
            top.iter()
                .map(|(path, bytes)| format!("{} {} MiB", escape_controls(path), mib(*bytes)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    format!(
        "warning: budget over: {} {} {unit} above {} {unit}{repository}{most}",
        over.limit,
        over.value,
        over.budget,
        unit = over.unit
    )
}

/// `bytes` in MiB to one decimal.
#[allow(
    clippy::cast_precision_loss,
    reason = "tenths of a MiB stay below 2^53 for any repository"
)]
fn mib(bytes: u64) -> f64 {
    let tenths = (u128::from(bytes) * 10 + u128::from(MIB / 2)) / u128::from(MIB);
    u64::try_from(tenths).unwrap_or(u64::MAX) as f64 / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn night(added_mib: u64, files_new: u64) -> Night {
        Night {
            repository: "local".into(),
            snapshot: "0123456789abcdef0123456789abcdef".into(),
            added: Some(added_mib * MIB),
            files_new: Some(files_new),
            top: vec![
                ("/srv/example/a".into(), 900 * MIB + MIB / 10),
                ("/srv/example/b".into(), 12),
            ],
        }
    }

    fn budget() -> Budget {
        Budget {
            max_added_packed: Some(300),
            max_files_new: Some(5000),
            max_duration: Some("30m".into()),
            inbox: None,
        }
    }

    #[test]
    fn a_night_within_every_limit_warns_of_nothing() {
        assert_eq!(warning(&budget(), "h", &[night(300, 5000)], 1800, 7), None);
    }

    #[test]
    fn each_limit_over_is_one_line_and_the_id_names_the_snapshot() {
        let w = warning(&budget(), "h", &[night(1076, 10205)], 4380, 7).expect("over");
        let most = "; most added: /srv/example/a 900.1 MiB, /srv/example/b 0 MiB";
        assert_eq!(
            w.lines,
            vec![
                format!(
                    "warning: budget over: max_added_packed 1076 MiB above 300 MiB (local){most}"
                ),
                format!(
                    "warning: budget over: max_files_new 10205 files above 5000 files (local){most}"
                ),
                format!("warning: budget over: max_duration 4380 s above 1800 s{most}"),
            ]
        );
        assert_eq!(w.id, "backup:budget:0123456789abcdef");
        let payload: Value = serde_json::from_str(&w.payload).expect("json");
        assert_eq!(
            payload,
            json!({
                "source": "backup",
                "host": "h",
                "over": [
                    {"limit": "max_added_packed", "value": 1076, "budget": 300, "unit": "MiB", "repository": "local"},
                    {"limit": "max_files_new", "value": 10205, "budget": 5000, "unit": "files", "repository": "local"},
                    {"limit": "max_duration", "value": 4380, "budget": 1800, "unit": "s", "repository": null},
                ],
                "top": [
                    {"path": "/srv/example/a", "added_mib": 900.1},
                    {"path": "/srv/example/b", "added_mib": 0.0},
                ],
            })
        );
    }

    #[test]
    fn only_the_duration_over_names_the_run_start() {
        let w = warning(&budget(), "h", &[], 1801, 1_765_000_000).expect("over");
        assert_eq!(w.id, "backup:budget:run-1765000000");
        assert_eq!(
            w.lines,
            vec!["warning: budget over: max_duration 1801 s above 1800 s".to_owned()]
        );
    }

    #[test]
    fn one_byte_over_shows_the_mib_above_the_budget() {
        let mut n = night(300, 1);
        n.added = Some(300 * MIB + 1);
        let w = warning(&budget(), "h", &[n], 1, 7).expect("over");
        assert!(
            w.lines[0].starts_with("warning: budget over: max_added_packed 301 MiB above 300 MiB"),
            "{:?}",
            w.lines
        );
    }

    #[test]
    fn a_missing_figure_is_no_limit_over() {
        let mut n = night(1000, 10000);
        n.added = None;
        n.files_new = None;
        assert_eq!(warning(&budget(), "h", &[n], 1, 7), None);
    }
}
