//! The owner's texts of a batch in the install language (ADR-0127 section 7.2): one summary a
//! non-technical owner reads in five seconds, with the commands of the answer.

use std::collections::BTreeMap;

use paseka_contracts::generated::c13;

use crate::config::Language;

/// Counts of a batch for its summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// Answers.
    pub turns: u64,
    /// Slow turns.
    pub slow: u64,
    /// Errors per class.
    pub errors: BTreeMap<&'static str, u64>,
    /// Turns per signal.
    pub signals: BTreeMap<&'static str, u64>,
}

/// The counts of `batch`.
pub fn counts(batch: &c13::Batch) -> Counts {
    let mut c = Counts::default();
    for day in &batch.days {
        c.turns += day.turns;
        c.slow += day.slow;
        for e in &day.errors {
            *c.errors.entry(e.class.as_str()).or_default() += e.count;
        }
        for s in &day.cases {
            *c.signals.entry(s.signal.as_str()).or_default() += s.count;
        }
    }
    c
}

/// The summary of `batch` with sha256 `sha256` and the commands of the answer; `to` is the
/// intake's host when `feedback.endpoint` is on (ADR-0137).
pub fn summary(batch: &c13::Batch, sha256: &str, language: Language, to: Option<&str>) -> String {
    let c = counts(batch);
    let n = |k: &str| c.signals.get(k).copied().unwrap_or(0);
    let errors: u64 = c.errors.values().sum();
    let top = c
        .errors
        .iter()
        .max_by_key(|(_, n)| **n)
        .map_or("", |(k, _)| *k);
    let h = &batch.header;
    let period = if h.period_from == h.period_to {
        h.period_from.clone()
    } else {
        format!("{} – {}", h.period_from, h.period_to)
    };
    let short = &sha256[..8.min(sha256.len())];
    match language {
        Language::Ru => {
            let mut parts = vec![
                format!("{} ответов", c.turns),
                format!("медленных {}", c.slow),
            ];
            if errors > 0 {
                parts.push(format!("ошибок {errors} (чаще всего {top})"));
            }
            if n("stopped") > 0 {
                parts.push(format!("вы остановили ответ {} раз", n("stopped")));
            }
            if n("reaction_negative") > 0 {
                parts.push(format!("👎 {}", n("reaction_negative")));
            }
            if n("bug") > 0 {
                parts.push(format!("/bug {}", n("bug")));
            }
            let ask = match to {
                Some(host) => format!(
                    "Отправить это на сервер разработчиков Пасеки ({host})? Его читают только разработчики; ничего не публикуется."
                ),
                None => "Отправить это разработчикам?".to_owned(),
            };
            format!(
                "За {period} (UTC): {}. Случаев: {}.\n{ask} Здесь нет текстов, имён и ссылок; идентификатор установки {}.\nОтправить: /feedback send {short}\nНе отправлять: /feedback no {short}\nЧто внутри: paseka feedback preview --json\n",
                parts.join(", "),
                batch.cases.len() as u64 + batch.cases_dropped,
                h.install_id,
            )
        }
        Language::En => {
            let mut parts = vec![format!("{} answers", c.turns), format!("{} slow", c.slow)];
            if errors > 0 {
                parts.push(format!("{errors} errors (mostly {top})"));
            }
            if n("stopped") > 0 {
                parts.push(format!("you stopped a reply {} times", n("stopped")));
            }
            if n("reaction_negative") > 0 {
                parts.push(format!("👎 {}", n("reaction_negative")));
            }
            if n("bug") > 0 {
                parts.push(format!("/bug {}", n("bug")));
            }
            let ask = match to {
                Some(host) => format!(
                    "Send this to the Paseka developers' server ({host})? Only the developers read it; nothing is public."
                ),
                None => "Send this to the developers?".to_owned(),
            };
            format!(
                "For {period} (UTC): {}. Cases: {}.\n{ask} No texts, names or links are in it; install id {}.\nSend: /feedback send {short}\nDon't send: /feedback no {short}\nWhat is inside: paseka feedback preview --json\n",
                parts.join(", "),
                batch.cases.len() as u64 + batch.cases_dropped,
                h.install_id,
            )
        }
    }
}

/// The owner's line for a document the intake took as `id` (ADR-0137).
pub fn delivered(id: &str, language: Language) -> String {
    match language {
        Language::Ru => format!("Отправлено разработчикам Пасеки, номер {id}. Спасибо!\n"),
        Language::En => format!("Sent to the Paseka developers, number {id}. Thank you!\n"),
    }
}

/// The owner's line with the link that opens a public issue from a report.
pub fn issue_link(url: &str, language: Language) -> String {
    match language {
        Language::Ru => format!(
            "Если хотите ещё и ПУБЛИЧНЫЙ issue на GitHub (его увидят все), откройте ссылку:\n{url}\n"
        ),
        Language::En => format!(
            "To also open a PUBLIC GitHub issue (anyone can read it), open this link:\n{url}\n"
        ),
    }
}
