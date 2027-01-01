//! The typed identifiers of people (ADR-0178 section 11): the Telegram user ids, phones and emails
//! that proposals and C7 `person_identifier` told, each with its source. A row stays on the entity
//! it was written on and a reader looks through `merged_into`, so a merge carries it and an undo
//! gives it back; only a split moves rows. [`Ties`] tells which people share a phone or an email and which two accounts keep
//! apart. No error of this module names a value.

use std::collections::HashSet;
use std::slice;

use rusqlite::{Connection, params};

use crate::api::ApiError;
use crate::edge::{Names, carried, names_alike};
use crate::model::{Entity, EntityId, EntityKind, Fact, FactId, UnixTime};
use crate::people::live_person;
use crate::store::{HOLDS, OWNER, Store, StoreError, norm};
use crate::wire::c7;

/// The most identifiers of one proposal.
const MAX_LISTED: usize = 20;

/// The most characters of a value.
const MAX_CHARS: usize = 320;

/// The signs that end a statement or a part of it, and a `+`, which starts the next number.
const ENDS: [char; 11] = [',', ';', ':', '!', '?', '"', '\'', '[', ']', '+', '\u{bb}'];

/// The entity `?1` and those merged into it.
const ITS_ENTITIES: &str = "(SELECT id FROM entities WHERE id = ?1 OR merged_into = ?1)";

/// Each identifier `i` with the live person `p` who holds it.
const HELD: &str = "person_identifiers i JOIN entities g ON g.id = i.entity
    JOIN entities p ON p.id = coalesce(g.merged_into, g.id) AND p.kind = 'person'";

/// The version `f` gave way to `l` as the same statement: with its text, or by a verdict of the
/// judge that stands.
const SAME_STATEMENT: &str = "f.text = l.text OR EXISTS (
    SELECT 1 FROM reconcile_judgement j
    WHERE j.fact = f.id AND j.hint = l.id AND j.applied = 'merged' AND j.undone_at IS NULL)";

/// After [`carried`]: the sources that gave the fact, and whether each surely did. An undone merge
/// leaves the sources of the fact it gave back on the other one, so there such a source is in doubt
/// unless it wrote or repeated a carried version. A repeat without a source is in doubt.
const SOURCES: &str = "
    SELECT o.source_ref,
        EXISTS (SELECT 1 FROM said s JOIN facts f ON f.id = s.id WHERE f.source_ref = o.source_ref)
        OR NOT EXISTS (
            SELECT 1 FROM said s JOIN facts f ON f.superseded_by = s.id
            JOIN reconcile_judgement j ON j.fact = f.id AND j.hint = s.id
            JOIN fact_sources u ON u.fact = f.id AND u.source_ref = o.source_ref
            WHERE j.applied = 'merged' AND j.undone_at IS NOT NULL)
    FROM said s CROSS JOIN fact_sources o ON o.fact = s.id
    UNION
    SELECT p.source_ref, p.source_ref IS NOT NULL
    FROM said s CROSS JOIN edge_proposal p ON p.fact_id = s.id WHERE p.status = 'duplicate'";

/// An identifier in the one form it is stored and compared in.
#[derive(PartialEq, Eq)]
pub(crate) struct Identifier {
    of_type: c7::IdentifierType,
    value: String,
}

impl Identifier {
    /// Whether it finds its person by itself: a phone or an email may be shared.
    pub(crate) fn is_account(&self) -> bool {
        self.of_type == c7::IdentifierType::TelegramUser
    }
}

/// `value` as an identifier of `of_type` is stored: a Telegram id as its digits, a phone as `+` and
/// its digits, an email in lower case; `None` when it does not fit the type.
fn normalised(of_type: c7::IdentifierType, value: &str) -> Option<String> {
    if value.chars().count() > MAX_CHARS {
        return None;
    }
    let value = value.trim();
    let digits_only = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match of_type {
        c7::IdentifierType::TelegramUser => {
            let id: u64 = value.parse().ok()?;
            (digits_only(value) && id > 0).then(|| id.to_string())
        }
        c7::IdentifierType::Phone => {
            let digits: String = value
                .strip_prefix('+')?
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '-' | '.'))
                .collect();
            let fits = (7..=15).contains(&digits.len())
                && digits_only(&digits)
                && !digits.starts_with('0');
            fits.then(|| format!("+{digits}"))
        }
        c7::IdentifierType::Email => {
            let (mailbox, host) = value.split_once('@')?;
            let fits = !mailbox.is_empty()
                && host.contains('.')
                && host.split('.').all(|label| !label.is_empty())
                && !host.contains('@')
                && !value.chars().any(|c| c.is_whitespace() || c.is_control());
            fits.then(|| value.to_lowercase())
        }
    }
}

/// The phones and emails `text` holds, as [`normalised`] writes them.
fn read(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, sign) in text.match_indices(['+', '@']) {
        let (before, after) = (&text[..at], &text[at + 1..]);
        if sign == "@" {
            out.extend(normalised(
                c7::IdentifierType::Email,
                &address(before, after),
            ));
        } else if !before.ends_with(char::is_alphanumeric) {
            let told = number(after);
            out.extend(told.and_then(|phone| normalised(c7::IdentifierType::Phone, &phone)));
        }
    }
    out
}

/// The address around an `@` that stands between `before` and `after`, without the punctuation of
/// the sentence.
fn address(before: &str, after: &str) -> String {
    let letter = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-');
    let mailbox = before
        .rsplit(|c: char| !letter(c) && !matches!(c, '_' | '%' | '+' | '\''))
        .next()
        .unwrap_or_default()
        .trim_start_matches(['.', '-', '\'']);
    let host = after
        .split(|c: char| !letter(c))
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', '-']);
    format!("{mailbox}@{host}")
}

/// The number at the start of `text`, which follows a `+`, as `+` and its digits; `None` when it
/// [`goes_on`] after them or after a dash with spaces around it, so that the digits read are not
/// all of it.
fn number(text: &str) -> Option<String> {
    let mut out = String::from("+");
    let mut gap = String::new();
    for (at, c) in text.char_indices() {
        let digits = out.len() - 1;
        if let Some(sign) = separator(c) {
            gap.push(sign);
        } else if c.is_ascii_digit() && within_number(&gap, digits) {
            gap.clear();
            out.push(c);
        } else {
            let ended = !within_number(&gap, digits) && (gap.contains('(') || !gap.contains('-'));
            return (ended || !goes_on(&text[at..])).then_some(out);
        }
    }
    Some(out)
}

/// `c` as what separates the groups of a number, a dash of any kind as `-`.
fn separator(c: char) -> Option<char> {
    match c {
        '-' | '\u{2010}'..='\u{2015}' | '\u{2212}' => Some('-'),
        '(' | ')' | '.' => Some(c),
        _ => c.is_whitespace().then_some(c),
    }
}

/// Whether `rest`, which follows a number, goes on with it: by a digit or by a mask of digits that
/// begins no word, also after a sign such as `/`. A comma, a bracket or a next `+` ends the number,
/// and so does a word or a sign of [`ENDS`] without a digit right after it.
fn goes_on(rest: &str) -> bool {
    let joins = |c: char| !(c.is_alphanumeric() || is_mask(c) || ENDS.contains(&c));
    let next = rest.trim_start_matches(joins);
    let unmasked = next.trim_start_matches(is_mask);
    if unmasked.len() < next.len() {
        return !unmasked.starts_with(char::is_alphabetic);
    }
    let mut chars = next.chars();
    match chars.next() {
        None | Some(',' | '[' | '+') => false,
        Some(c) => c.is_numeric() || chars.as_str().starts_with(char::is_numeric),
    }
}

/// Whether `c` stands for a hidden digit: a Latin or Cyrillic `x`, a sign used for one, or an
/// ellipsis.
fn is_mask(c: char) -> bool {
    matches!(
        c,
        'x' | 'X' | '\u{445}' | '\u{425}' | '\u{d7}' | '*' | '#' | '_' | '\u{2022}' | '\u{2026}'
    )
}

/// Whether a number goes on after its first `digits` digits and the separators `gap`: they are of
/// one sort but for parentheses, which open after the country code only. The end of a sentence or
/// a year in parentheses ends the number.
fn within_number(gap: &str, digits: usize) -> bool {
    let mut plain = gap.chars().filter(|c| !matches!(c, '(' | ')'));
    let first = plain.next();
    plain.all(|c| Some(c) == first) && (digits <= 3 || !gap.contains('('))
}

/// Which live people have a Telegram id, and which two have a phone or an email in common.
#[derive(Default)]
pub(crate) struct Ties {
    accounts: HashSet<EntityId>,
    /// The pairs with a phone or an email in common, the smaller id first.
    pub(crate) sharing: HashSet<(EntityId, EntityId)>,
}

impl Ties {
    /// Those at `now`, from the stored identifiers and from the phones and emails in the texts of the
    /// current facts whose attribute names a phone or an email, facts waiting for the judge
    /// included.
    pub(crate) fn read(store: &Store, now: UnixTime) -> Result<Self, StoreError> {
        let mut out = Self::default();
        let mut reached: Vec<(String, EntityId)> = Vec::new();
        let mut held = store.conn().prepare(&format!(
            "SELECT p.id, i.type = 'telegram_user', i.value FROM {HELD}"
        ))?;
        let mut rows = held.query([])?;
        while let Some(r) = rows.next()? {
            let person = EntityId(r.get(0)?);
            if r.get(1)? {
                out.accounts.insert(person);
            } else {
                reached.push((r.get(2)?, person));
            }
        }
        let mut told = store.conn().prepare(&format!(
            "SELECT p.id, f.text FROM facts f JOIN entities p ON p.id = f.entity
             WHERE p.kind = 'person' AND f.sensitivity <> 'secret' AND {HOLDS}
               AND (f.attribute LIKE '%phone%' OR f.attribute LIKE '%email%')"
        ))?;
        let mut rows = told.query([now, now])?;
        while let Some(r) = rows.next()? {
            let person = EntityId(r.get(0)?);
            let values = read(&r.get::<_, String>(1)?).into_iter();
            reached.extend(values.map(|value| (value, person.clone())));
        }
        crate::sort::sort(&mut reached);
        reached.dedup();
        for group in reached.chunk_by(|a, b| a.0 == b.0) {
            for (i, (_, one)) in group.iter().enumerate() {
                let rest = group[i + 1..].iter();
                out.sharing
                    .extend(rest.map(|(_, other)| (one.clone(), other.clone())));
            }
        }
        Ok(out)
    }

    /// Whether their accounts make `one` and `other`, the smaller id first, two people: each has a
    /// Telegram id and they have no phone or email in common.
    pub(crate) fn apart(&self, one: &EntityId, other: &EntityId) -> bool {
        self.accounts.contains(one)
            && self.accounts.contains(other)
            && !self.sharing.contains(&(one.clone(), other.clone()))
    }
}

/// The identifiers `c` lists, each once; or why the list is refused whatever the garden holds: it
/// is too long, `c` names no person, or a value does not fit its type.
pub(crate) fn listed(c: &c7::ProposeRequest) -> Result<Vec<Identifier>, &'static str> {
    let given = c.identifiers.as_deref().unwrap_or_default();
    if given.is_empty() {
        return Ok(Vec::new());
    }
    if given.len() > MAX_LISTED {
        return Err("`identifiers` holds at most 20 entries");
    }
    if c.kind != Some(c7::EntityKind::Person) || c.entity.is_none() {
        return Err("`identifiers` need an `entity` of `kind` `person`");
    }
    let mut out = Vec::with_capacity(given.len());
    for i in given {
        let one = fitting(i)?;
        if !out.contains(&one) {
            out.push(one);
        }
    }
    Ok(out)
}

/// `given` as it is stored, or why its value does not fit its type.
fn fitting(given: &c7::PersonIdentifier) -> Result<Identifier, &'static str> {
    let of_type = given.r#type;
    let value = normalised(of_type, &given.value).ok_or(match of_type {
        c7::IdentifierType::TelegramUser => "a `telegram_user` identifier is not a user id",
        c7::IdentifierType::Phone => {
            "a `phone` identifier is not a number in international form with `+`"
        }
        c7::IdentifierType::Email => "an `email` identifier is not an address",
    })?;
    Ok(Identifier { of_type, value })
}

/// Checks the identifiers of a proposal as it enters the garden.
///
/// # Errors
///
/// [`ApiError::Invalid`] for a list [`listed`] refuses, or one on a proposal about the owner or
/// about a stored entity that is no person; failures of the store.
pub(crate) fn check(store: &Store, c: &c7::ProposeRequest) -> Result<(), ApiError> {
    let refusal = |why: &str| ApiError::Invalid(why.to_owned());
    let given = listed(c).map_err(refusal)?;
    let Some(name) = c.entity.as_deref().filter(|_| !given.is_empty()) else {
        return Ok(());
    };
    let stands = store.survivor(&EntityId(name.to_owned()))?;
    let owner = store.survivor(&EntityId(OWNER.to_owned()))?;
    if name == OWNER
        || stands.as_ref().is_some_and(|e| e.id.0 == OWNER)
        || owner.is_some_and(|e| names_alike(&e, name))
    {
        return Err(refusal("`identifiers` are not taken for the owner"));
    }
    if stands.is_some_and(|e| e.kind != EntityKind::Person && !names_alike(&e, name)) {
        return Err(refusal("`identifiers` need an `entity` that is a person"));
    }
    Ok(())
}

/// The entity `text` stands for as an id. An id is made of a name, so a text that is also like a
/// name of its entity is taken for a name and answers `None`.
pub(crate) fn by_id(store: &Store, text: &str) -> Result<Option<Entity>, StoreError> {
    let found = store.survivor(&EntityId(text.to_owned()))?;
    Ok(found.filter(|e| !names_alike(e, text)))
}

/// The live people who hold a Telegram id of `given`, each once.
pub(crate) fn holders(store: &Store, given: &[Identifier]) -> Result<Vec<Entity>, StoreError> {
    let sql = format!(
        "SELECT DISTINCT p.id FROM {HELD}
         WHERE i.type = 'telegram_user' AND i.value = ?1 ORDER BY p.id"
    );
    let mut out: Vec<Entity> = Vec::new();
    for i in given.iter().filter(|i| i.is_account()) {
        let ids: Vec<String> = store
            .conn()
            .prepare(&sql)?
            .query_map([&i.value], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in ids {
            if out.iter().all(|e| e.id.0 != id) {
                let person = store.entity(&EntityId(id))?;
                out.extend(person);
            }
        }
    }
    Ok(out)
}

/// Whether the live entity `id` holds a Telegram id.
pub(crate) fn has_account(c: &Connection, id: &EntityId) -> Result<bool, StoreError> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM person_identifiers
             WHERE type = 'telegram_user' AND entity IN {ITS_ENTITIES})"
    );
    Ok(c.query_row(&sql, [&id.0], |r| r.get(0))?)
}

/// Writes at `at` what the proposal `c`, settled as `fact`, tells of its person: each identifier
/// the person does not hold yet and, when a Telegram id found them, the name `c` used as an alias.
/// The owner and an entity of another kind take neither, and a Telegram id another live person
/// holds stays theirs.
///
/// # Errors
///
/// [`StoreError::Invalid`] for a list [`listed`] refuses; failures of the store.
pub(crate) fn learn(
    store: &mut Store,
    fact: &FactId,
    c: &c7::ProposeRequest,
    at: UnixTime,
) -> Result<(), StoreError> {
    let given = listed(c).map_err(|why| StoreError::Invalid(why.to_owned()))?;
    let Some(name) = c.entity.as_deref().filter(|_| !given.is_empty()) else {
        return Ok(());
    };
    let missing = || StoreError::NotFound(format!("fact {}", fact.0));
    let about = store.fact(fact)?.ok_or_else(missing)?.entity;
    let person = store.survivor(&about)?.ok_or_else(missing)?;
    if person.kind != EntityKind::Person || person.id.0 == OWNER {
        return Ok(());
    }
    let id = person.id.clone();
    if holders(store, &given)?.iter().any(|e| e.id == id) {
        call_also(store, person, name)?;
    }
    write(store, &id, &given, &c.source_ref, at)
}

/// Writes at `at` the Telegram id of `req` on the live person its entity stands for, in one unit of
/// work, or tells the first reason that keeps it from writing: they hold one, another live person
/// holds this one, or no current fact of theirs came from the source of `req`.
///
/// # Errors
///
/// [`StoreError::Invalid`] for an identifier that is no Telegram id, the owner or an entity that is
/// no person, [`StoreError::NotFound`] for an unknown entity; failures of the store.
pub(crate) fn tell(
    store: &mut Store,
    req: &c7::PersonIdentifierRequest,
    at: UnixTime,
) -> Result<c7::PersonIdentifierStatus, StoreError> {
    let refusal = |why: &str| StoreError::Invalid(why.to_owned());
    let given = fitting(&req.identifier).map_err(refusal)?;
    if !given.is_account() {
        return Err(refusal("`identifier` is not of type `telegram_user`"));
    }
    if req.entity == OWNER {
        return Err(refusal("`identifier` is not taken for the owner"));
    }
    store.atomically(|s| {
        let id = live_person(s, &EntityId(req.entity.clone()))?.id;
        if id.0 == OWNER {
            return Err(refusal("`identifier` is not taken for the owner"));
        }
        if has_account(s.conn(), &id)? {
            return Ok(c7::PersonIdentifierStatus::HasAccount);
        }
        let given = slice::from_ref(&given);
        if !holders(s, given)?.is_empty() {
            return Ok(c7::PersonIdentifierStatus::OtherHolder);
        }
        if !came_from(s.conn(), &id, &req.source_ref, at)? {
            return Ok(c7::PersonIdentifierStatus::NoFact);
        }
        write(s, &id, given, &req.source_ref, at)?;
        Ok(c7::PersonIdentifierStatus::Written)
    })
}

/// Whether a fact of the live entity `id` that is current at `now`, waiting for the judge or not,
/// has the source `source_ref` and surely came from it ([`SOURCES`]).
fn came_from(
    c: &Connection,
    id: &EntityId,
    source_ref: &str,
    now: UnixTime,
) -> Result<bool, StoreError> {
    let facts: Vec<String> = c
        .prepare(&format!(
            "SELECT f.id FROM facts f WHERE f.entity = ?3 AND {HOLDS}
               AND EXISTS (SELECT 1 FROM fact_sources o
                   WHERE o.fact = f.id AND o.source_ref = ?4)"
        ))?
        .query_map(params![now, now, id.0, source_ref], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let told = sources(c, &facts)?;
    Ok(told
        .iter()
        .any(|(by, sure)| *sure && by.as_deref() == Some(source_ref)))
}

/// Makes `name` an alias of `person`, unless it is one of their names, a name of another live
/// person or an entity's id.
pub(crate) fn call_also(
    store: &mut Store,
    mut person: Entity,
    name: &str,
) -> Result<(), StoreError> {
    let wanted = norm(name);
    let mut borne = std::iter::once(&person.name).chain(&person.aliases);
    if borne.any(|n| norm(n) == wanted) || by_id(store, name)?.is_some() {
        return Ok(());
    }
    let bearers = Names::new(store, Some(EntityKind::Person)).equal(name)?;
    if bearers.iter().any(|e| e.id != person.id) {
        return Ok(());
    }
    person.aliases.push(name.trim().to_owned());
    store.upsert_entity_unresolved(&person)
}

/// Writes each of `given` that the person `id` does not hold, told by `source_ref` at `at`.
fn write(
    store: &Store,
    id: &EntityId,
    given: &[Identifier],
    source_ref: &str,
    at: UnixTime,
) -> Result<(), StoreError> {
    let mut held = store.conn().prepare(&format!(
        "SELECT 1 FROM person_identifiers
         WHERE type = ?2 AND value = ?3 AND entity IN {ITS_ENTITIES}"
    ))?;
    for i in given {
        let of_type = i.of_type.as_str();
        if held.exists(params![id.0, of_type, i.value])?
            || !holders(store, slice::from_ref(i))?.is_empty()
        {
            continue;
        }
        store.conn().execute(
            "INSERT INTO person_identifiers (entity, type, value, source_ref, learned_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.0, of_type, i.value, source_ref, at],
        )?;
    }
    Ok(())
}

/// Moves to `into` each identifier of `from`, or of an entity merged into it, whose source gave
/// `from` some of `moved`, the facts the split `split` moved, and no other: a fact that stays or
/// that another standing split took, and that may be from the source, keeps it where it is. A moved
/// one is recorded with the entity it was on, for [`give_back`].
pub(crate) fn follow_split(
    c: &Connection,
    split: i64,
    from: &EntityId,
    into: &EntityId,
    moved: &[(FactId, Fact)],
) -> Result<(), StoreError> {
    let rows: Vec<(i64, String, String)> = c
        .prepare(&format!(
            "SELECT id, entity, source_ref FROM person_identifiers
             WHERE entity IN {ITS_ENTITIES} ORDER BY source_ref, id"
        ))?
        .query_map([&from.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let left = sources(c, &not_moved(c, split, from)?)?;
    let moved: Vec<String> = moved.iter().map(|(_, f)| f.id.0.clone()).collect();
    let gone = sources(c, &moved)?;
    for told in rows.chunk_by(|a, b| a.2 == b.2) {
        let source = &told[0].2;
        let stays = left
            .iter()
            .any(|(by, _)| by.as_ref().is_none_or(|by| by == source));
        let follows = gone
            .iter()
            .any(|(by, sure)| *sure && by.as_ref() == Some(source));
        if stays || !follows {
            continue;
        }
        for (id, holder, _) in told {
            c.execute(
                "INSERT INTO split_identifiers (split, identifier, entity) VALUES (?1, ?2, ?3)",
                params![split, id, holder],
            )?;
            c.execute(
                "UPDATE person_identifiers SET entity = ?2 WHERE id = ?1",
                params![id, into.0],
            )?;
        }
    }
    Ok(())
}

/// The sources that gave each of `facts` or a statement it carries, `None` for one not kept, and
/// whether each surely did.
fn sources(c: &Connection, facts: &[String]) -> Result<Vec<(Option<String>, bool)>, StoreError> {
    let mut select = c.prepare(&format!("{}{SOURCES}", carried(SAME_STATEMENT)))?;
    let mut out = Vec::new();
    for fact in facts {
        for told in select.query_map([fact], |r| Ok((r.get(0)?, r.get(1)?)))? {
            out.push(told?);
        }
    }
    Ok(out)
}

/// The facts of `from` the split `split` did not move: its current ones and those that the other
/// splits not undone took off it to an entity it does not stand for.
fn not_moved(c: &Connection, split: i64, from: &EntityId) -> Result<Vec<String>, StoreError> {
    let mut out: Vec<String> = c
        .prepare("SELECT id FROM facts WHERE entity = ?1 AND superseded_at IS NULL")?
        .query_map([&from.0], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let others: Vec<(i64, String)> = c
        .prepare(
            "SELECT j.id, j.copies FROM split_journal j
             JOIN entities f ON f.id = j.entity JOIN entities t ON t.id = j.into_entity
             WHERE j.undone_at IS NULL AND j.id <> ?2
               AND coalesce(f.merged_into, f.id) = ?1 AND coalesce(t.merged_into, t.id) <> ?1",
        )?
        .query_map(params![from.0, split], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, copies) in others {
        let pairs: Vec<(String, String)> = serde_json::from_slice(copies.as_bytes())
            .map_err(|_| StoreError::Corrupt(format!("split {id}: copies")))?;
        out.extend(pairs.into_iter().map(|(original, _)| original));
    }
    Ok(out)
}

/// Gives the identifiers the split `split` moved that still stand on `into`, or on an entity merged
/// into it, back to the entity each was on.
pub(crate) fn give_back(c: &Connection, split: i64, into: &EntityId) -> Result<(), StoreError> {
    c.execute(
        &format!(
            "UPDATE person_identifiers SET entity = m.entity FROM split_identifiers m
             WHERE m.split = ?2 AND m.identifier = person_identifiers.id
               AND person_identifiers.entity IN {ITS_ENTITIES}"
        ),
        params![into.0, split],
    )?;
    Ok(())
}
