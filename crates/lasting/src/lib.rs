//! Which attributes of a person last and which change, by the words of the attribute's name, the
//! age at which a statement of a changing one is stale, which attributes are rules of the
//! assistant's work and say nothing of the person (ADR-0199), and which tell where a person lives
//! (ADR-0202).

#![forbid(unsafe_code)]

/// The age in seconds past which a statement no longer speaks for the present: two years of
/// 365.25 days.
pub const STALE_SECONDS: u32 = 63_115_200;

/// Words that make an attribute lasting whatever else its name holds.
const LASTING: [&str; 12] = [
    "birth",
    "birthday",
    "birthdate",
    "birthplace",
    "born",
    "origin",
    "education",
    "degree",
    "diploma",
    "citizenship",
    "nationality",
    "native",
];

/// Words that make an attribute lasting only without a word of [`CHANGING`]: `full_name` is the
/// person's own, `employer_name` is not.
const NAMES: [&str; 2] = ["name", "surname"];

/// Words that make an attribute without a word of [`LASTING`] changing.
const CHANGING: [&str; 20] = [
    "city",
    "town",
    "country",
    "address",
    "residence",
    "location",
    "employer",
    "company",
    "workplace",
    "job",
    "position",
    "role",
    "title",
    "occupation",
    "profession",
    "salary",
    "income",
    "status",
    "level",
    "age",
];

/// Words that name a rule or a setting.
const RULES: [&str; 19] = [
    "policy",
    "policies",
    "rule",
    "rules",
    "convention",
    "conventions",
    "guideline",
    "guidelines",
    "instruction",
    "instructions",
    "workflow",
    "process",
    "protocol",
    "format",
    "retention",
    "routing",
    "authorization",
    "default",
    "defaults",
];

/// Words of the assistant's work: its tools, its talk, code and infrastructure. A word that is as
/// much of a person's own life (`card`, `chat`, `test`, `reminder`) is not one.
const WORKINGS: [&str; 48] = [
    "agent",
    "agents",
    "assistant",
    "secretary",
    "bot",
    "bots",
    "hive",
    "prompt",
    "prompts",
    "code",
    "coding",
    "task",
    "tasks",
    "issue",
    "issues",
    "sprint",
    "repo",
    "repository",
    "git",
    "branch",
    "commit",
    "merge",
    "ci",
    "cron",
    "deploy",
    "deployment",
    "release",
    "server",
    "servers",
    "infrastructure",
    "backup",
    "backups",
    "log",
    "logs",
    "logging",
    "notification",
    "notifications",
    "attachment",
    "attachments",
    "files",
    "question",
    "questions",
    "answer",
    "answers",
    "reply",
    "replies",
    "response",
    "outreach",
];

/// Neighbouring words that name a setting of the assistant's work by themselves: the hour its
/// counts of a day end, the city its trial requests ask about.
const SETTINGS: [[&str; 2]; 3] = [["logical", "day"], ["day", "boundary"], ["test", "city"]];

/// Whether `attribute` is by its whole words, as in [`nature`], a rule or a setting of the
/// assistant's work, `code_tasks_policy`, and so says nothing of the person it stands on. A rule
/// alone does not tell: `insurance_policy` and `morning_no_chats_rule` are the person's own.
pub fn working_rule(attribute: &str) -> bool {
    let words = || {
        attribute
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
    };
    let has = |list: &[&str]| {
        words().any(|word| list.iter().any(|known| word.eq_ignore_ascii_case(known)))
    };
    let setting = || {
        words().zip(words().skip(1)).any(|(a, b)| {
            SETTINGS
                .iter()
                .any(|[c, d]| a.eq_ignore_ascii_case(c) && b.eq_ignore_ascii_case(d))
        })
    };
    has(&RULES) && has(&WORKINGS) || setting()
}

/// Words that name a place where one lives.
const PLACES: [&str; 8] = [
    "city",
    "town",
    "country",
    "address",
    "residence",
    "location",
    "district",
    "region",
];

/// Words that keep an attribute a place where one lives: any other word, as in `birth_city`,
/// `legal_address` or `residence_permit`, makes it something else.
const DWELLING: [&str; 5] = ["home", "current", "living", "place", "of"];

/// Whether `attribute` tells where a person lives, as a city, a country or an address, by its whole
/// words as in [`nature`]. All of them tell of the one place a person lives at.
pub fn residence(attribute: &str) -> bool {
    let mut words = attribute
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let has = |list: &[&str], word: &str| list.iter().any(|known| word.eq_ignore_ascii_case(known));
    let mut place = false;
    let dwelling = words.all(|word| {
        let named = has(&PLACES, word);
        place |= named;
        named || has(&DWELLING, word)
    });
    dwelling && place
}

/// What the name of an attribute says of its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nature {
    /// A value holds for life.
    Lasting,
    /// A value gives way to another one.
    Changing,
    /// The name does not tell.
    Untold,
}

/// The nature of `attribute` by its whole words, runs of letters and digits in any case.
pub fn nature(attribute: &str) -> Nature {
    let has = |list: &[&str]| {
        attribute
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| list.iter().any(|known| word.eq_ignore_ascii_case(known)))
    };
    if has(&LASTING) {
        Nature::Lasting
    } else if has(&CHANGING) {
        Nature::Changing
    } else if has(&NAMES) {
        Nature::Lasting
    } else {
        Nature::Untold
    }
}
