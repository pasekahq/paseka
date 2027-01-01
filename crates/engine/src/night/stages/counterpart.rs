//! Whom a private chat of the archive is with (ADR-0186 section 10). A chat kept as monthly files
//! is told by the index beside its directory, a chat kept as messages by the user id its writers
//! carry. Any doubt gives nobody: a fact without an identifier still finds its person by name, one
//! with a wrong identifier lands on somebody else's card.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::{Fail, Night};
use crate::night::client::{self, Archive};
use crate::night::inventory::{self, Key, Shape};
use crate::wire::c7::{IdentifierType, PersonIdentifier, PersonRef};
use crate::wire::c10::{Entry, Listed};

/// The directory of the chats kept as monthly files, under any root; its index is the file
/// `<directory>.jsonl`.
const CHATS: &str = "telegram/chats";
/// The type an index gives a chat with a person.
const PERSONAL: &str = "personal_chat";
/// Most names that write in a chat looked at as a private one: two people, one or two renamed.
const PRIVATE_NAMES: usize = 4;

/// The person a private chat is with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Counterpart {
    /// The person's Telegram user id, which is also the id of the chat.
    pub(super) id: String,
    /// The name the chat has or the person writes under; `None` when the index gives none.
    name: Option<String>,
}

impl Counterpart {
    fn new(id: &str, name: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            // The name goes on a line of the prompt.
            name: name
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty()),
        }
    }

    /// The id as the garden takes it.
    pub(super) fn identifier(&self) -> PersonIdentifier {
        telegram_user(&self.id)
    }
}

/// The Telegram user id `id` as the garden takes it.
pub(super) fn telegram_user(id: &str) -> PersonIdentifier {
    PersonIdentifier {
        r#type: IdentifierType::TelegramUser,
        value: id.to_owned(),
    }
}

/// What the prompt calls the unit `key`: its key and, for a private chat, the person it is `with`.
pub(super) fn label(key: &str, with: Option<&Counterpart>) -> String {
    with.map_or_else(
        || key.to_owned(),
        |person| {
            let name = person.name.as_deref().unwrap_or("a person without a name");
            format!("{key}, a private chat with {name}")
        },
    )
}

/// The number of a source in the stock and the id of one of its chats, or the path of an index.
type Place = (u16, String);

/// What the stock saw of chats, and what the run read of them since.
#[derive(Default)]
pub(super) struct Chats {
    /// The newest version of each index: when it was made and its item.
    indexes: HashMap<Place, (f64, String)>,
    /// The first item of each name that writes in a chat kept as messages.
    authors: BTreeMap<Place, BTreeMap<String, String>>,
    /// The people of the private chats each index read lists, by id, with the chat's name.
    listed: HashMap<Place, HashMap<String, Option<String>>>,
    /// The chats kept as monthly files that have the id of a user: the index of each and the id.
    months: HashSet<(Place, String)>,
    /// The user id of the writer of each message read.
    senders: Senders,
}

/// The user id of the writer of a message by its item, `None` for one that tells none.
type Senders = HashMap<String, Option<String>>;

impl Chats {
    /// Takes note of `entry` of `source`, whose key is `key`, whatever the screen makes of it.
    pub(super) fn note(&mut self, source: u16, entry: &Listed, key: &Key) {
        if key.shape != Shape::Message
            && let Some((index, id)) = month_of(&key.unit).filter(|(_, id)| is_user_id(id))
        {
            self.months.insert(((source, index), id.to_owned()));
        }
        match key.shape {
            Shape::Message => {
                let who = entry.who.as_deref().filter(|who| !who.trim().is_empty());
                if let Some(who) = who.filter(|_| key.needs_who && is_user_id(&key.unit)) {
                    self.authors
                        .entry((source, key.unit.clone()))
                        .or_default()
                        .entry(who.to_owned())
                        .or_insert_with(|| entry.id.clone());
                }
            }
            Shape::Document => {
                let Some((path, made)) = index_version(&entry.external_id) else {
                    return;
                };
                let place = (source, path.to_owned());
                let known = self.indexes.get(&place);
                if known.is_none_or(|(newest, _)| *newest < made) {
                    self.indexes.insert(place, (made, entry.id.clone()));
                }
            }
            Shape::Slice => {}
        }
    }
}

/// A chat of the stock that may be with a person: one its index says is, or one kept as messages
/// whose id is that of a user.
pub(super) struct Private {
    source: u16,
    /// The index of a chat kept as monthly files.
    index: Option<String>,
    /// The id of the chat, which is the person's when it is with one.
    pub(super) id: String,
    /// The name of the chat in its index, or every name that writes in it but the owner's roles.
    pub(super) names: Vec<String>,
}

impl Private {
    /// Whether `entry` of the archive is of this chat, a chat of one of `sources`, the stock's.
    pub(super) fn holds(&self, sources: &[String], entry: &Entry) -> bool {
        if sources.get(usize::from(self.source)) != Some(&entry.source) {
            return false;
        }
        let key = inventory::key(&entry.source, &entry.external_id, &entry.kind, "");
        match &self.index {
            None => key.shape == Shape::Message && key.needs_who && key.unit == self.id,
            Some(index) => {
                key.shape != Shape::Message
                    && month_of(&key.unit).is_some_and(|(path, id)| path == *index && id == self.id)
            }
        }
    }
}

/// Whether `text` is a Telegram user id in its one form.
fn is_user_id(text: &str) -> bool {
    text.parse::<u64>()
        .is_ok_and(|id| id > 0 && id.to_string() == text)
}

/// Whether the path `dir` is the directory of the chats of some root.
fn holds_chats(dir: &str) -> bool {
    dir.strip_suffix(CHATS)
        .is_some_and(|root| root.is_empty() || root.ends_with('/'))
}

/// The path of the index the document `external_id` is a version of, and when that version was
/// made: `<path>#<at>`, or the bare path for the first one.
fn index_version(external_id: &str) -> Option<(&str, f64)> {
    let (path, made) = match external_id.rsplit_once('#') {
        Some((path, at)) => (path, at.parse().ok().filter(|at: &f64| at.is_finite())?),
        None => (external_id, f64::NEG_INFINITY),
    };
    holds_chats(path.strip_suffix(".jsonl")?).then_some((path, made))
}

/// The path of the index and the id of the chat whose month the file `path` holds.
fn month_of(path: &str) -> Option<(String, &str)> {
    let (dir, file) = path.rsplit_once('/')?;
    let (chats, id) = dir.rsplit_once('/')?;
    let month = file.split('#').next()?.strip_suffix(".jsonl")?;
    let monthly = month.len() == "YYYY-MM".len() && inventory::name_period(month).is_some();
    (monthly && holds_chats(chats)).then(|| (format!("{chats}.jsonl"), id))
}

/// The chats with a person the lines of `index` list, by id, with their names.
fn personal_chats(index: &[u8]) -> HashMap<String, Option<String>> {
    let mut people = HashMap::new();
    for line in String::from_utf8_lossy(index).lines() {
        let Ok(chat) = serde_json::from_slice::<Value>(line.as_bytes()) else {
            continue;
        };
        let field = |name: &str| chat.get(name).and_then(Value::as_str);
        if field("type") == Some(PERSONAL)
            && let Some(id) = field("id").filter(|id| is_user_id(id))
        {
            people.insert(id.to_owned(), field("name").map(str::to_owned));
        }
    }
    people
}

/// The user id of the writer of the message `original`; `None` for a channel or a group that writes
/// as itself, and for bytes that are no message.
fn writer_of(original: &[u8]) -> Option<String> {
    let message: Value = serde_json::from_slice(original).ok()?;
    let id = message.get("from_id")?.as_str()?.strip_prefix("user")?;
    is_user_id(id).then(|| id.to_owned())
}

/// Whether the archive answered that it cannot give the item, which no later try would change.
pub(super) fn unreadable(e: &client::Error) -> bool {
    e.status().is_some() && !e.busy()
}

impl Night<'_> {
    /// The person the private chat a unit is of is with: `name` is the unit's session or file and
    /// `shape` tells which. `None` when the unit is of no private chat or the archive does not say.
    pub(super) fn counterpart(
        &mut self,
        archive: &Archive,
        chats: &mut Chats,
        source: u16,
        shape: Shape,
        name: &str,
    ) -> Result<Option<Counterpart>, Fail> {
        if shape == Shape::Message {
            return self.correspondent(archive, chats, &(source, name.to_owned()));
        }
        let Some((index, id)) = month_of(name) else {
            return Ok(None);
        };
        self.listed(archive, chats, &(source, index), id)
    }

    /// The person the chat `id` kept as monthly files is with, by its index at `place`.
    fn listed(
        &mut self,
        archive: &Archive,
        chats: &mut Chats,
        place: &Place,
        id: &str,
    ) -> Result<Option<Counterpart>, Fail> {
        if !chats.listed.contains_key(place) {
            let original = match chats.indexes.get(place) {
                Some((_, item)) => self.original(archive, item, unreadable)?,
                None => None,
            };
            let people = original.map_or_else(HashMap::new, |index| personal_chats(&index.bytes));
            chats.listed.insert(place.clone(), people);
        }
        let known = chats.listed.get(place).and_then(|people| people.get(id));
        Ok(known.map(|called| Counterpart::new(id, called.as_deref())))
    }

    /// The chats of the stock that may be with a person who has a name. Of the archive only the
    /// indexes of the chats kept as monthly files are read: nothing else holds those names.
    #[cold]
    pub(super) fn private_chats(
        &mut self,
        archive: &Archive,
        seen: &mut Chats,
    ) -> Result<Vec<Private>, Fail> {
        let mut private = Vec::new();
        for (place, id) in seen.months.iter().cloned().collect::<Vec<_>>() {
            let with = self.listed(archive, seen, &place, &id)?;
            if let Some(called) = with.and_then(|person| person.name) {
                private.push(Private {
                    source: place.0,
                    index: Some(place.1),
                    id,
                    names: vec![called],
                });
            }
        }
        for ((source, id), authors) in &seen.authors {
            private.push(Private {
                source: *source,
                index: None,
                id: id.clone(),
                names: authors
                    .keys()
                    .filter(|who| !inventory::owner_role(Some(who.as_str())))
                    .cloned()
                    .collect(),
            });
        }
        Ok(private)
    }

    /// Those of `people`, by name, whose name the person `chat` is with bears in it; nobody when
    /// the chat is with no person.
    pub(super) fn bearers<'p>(
        &mut self,
        archive: &Archive,
        seen: &mut Chats,
        chat: &Private,
        people: &'p HashMap<String, PersonRef>,
    ) -> Result<Vec<&'p PersonRef>, Fail> {
        let known = chat
            .names
            .iter()
            .filter_map(|who| people.get(who).map(|person| (who, person)));
        if chat.index.is_some() {
            return Ok(known.map(|(_, person)| person).collect());
        }
        let place = (chat.source, chat.id.clone());
        let authors = seen.authors.get(&place);
        let mut found = Vec::new();
        for (who, person) in known {
            let Some(item) = authors.and_then(|first| first.get(who)) else {
                continue;
            };
            let sender = self.sender(archive, &mut seen.senders, item)?;
            if sender.as_ref() == Some(&chat.id) {
                found.push(person);
            }
        }
        if !found.is_empty() {
            let writers = self.writers(archive, seen, &place)?;
            if self.saved_messages(archive, seen, &place, &writers)? {
                found.clear();
            }
        }
        Ok(found)
    }

    /// The person the chat `place` kept as messages is with: the writer whose user id is the id of
    /// the chat, unless that is the owner, whose saved messages are such a chat.
    fn correspondent(
        &mut self,
        archive: &Archive,
        chats: &mut Chats,
        place: &Place,
    ) -> Result<Option<Counterpart>, Fail> {
        let writers = self.writers(archive, chats, place)?;
        let Some((name, id)) = writers.iter().find(|(_, id)| *id == place.1) else {
            return Ok(None);
        };
        if self.saved_messages(archive, chats, place, &writers)? {
            return Ok(None);
        }
        Ok(Some(Counterpart::new(id, Some(name))))
    }

    /// Whether `place`, where `writers` write, is the owner's saved messages: nobody else writes in
    /// it, and the same user writes in the private chat of another person.
    fn saved_messages(
        &mut self,
        archive: &Archive,
        chats: &mut Chats,
        place: &Place,
        writers: &[(String, String)],
    ) -> Result<bool, Fail> {
        let every = chats.authors.get(place).map_or(0, BTreeMap::len);
        if every > writers.len() || writers.iter().any(|(_, id)| *id != place.1) {
            return Ok(false);
        }
        let shared: Vec<Place> = chats
            .authors
            .iter()
            .filter(|(other, names)| {
                other.0 == place.0
                    && other.1 != place.1
                    && names.len() <= PRIVATE_NAMES
                    && writers.iter().any(|(name, _)| names.contains_key(name))
            })
            .map(|(other, _)| other.clone())
            .collect();
        for other in shared {
            let present = self.writers(archive, chats, &other)?;
            let among = |user: &str| present.iter().any(|(_, id)| id == user);
            if among(&other.1) && among(&place.1) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The names that write in `place` with their user ids, from one item of each.
    /// A name of the owner's role and one whose item gives no user id are left out.
    fn writers(
        &mut self,
        archive: &Archive,
        chats: &mut Chats,
        place: &Place,
    ) -> Result<Vec<(String, String)>, Fail> {
        let mut found = Vec::new();
        for (name, item) in chats.authors.get(place).into_iter().flatten() {
            if inventory::owner_role(Some(name)) {
                continue;
            }
            if let Some(id) = self.sender(archive, &mut chats.senders, item)? {
                found.push((name.clone(), id));
            }
        }
        Ok(found)
    }

    /// The user id of the writer of the message `item`, read once a run into `senders`.
    fn sender(
        &mut self,
        archive: &Archive,
        senders: &mut Senders,
        item: &str,
    ) -> Result<Option<String>, Fail> {
        if let Some(known) = senders.get(item) {
            return Ok(known.clone());
        }
        let original = self.original(archive, item, unreadable)?;
        let id = original.and_then(|message| writer_of(&message.bytes));
        senders.insert(item.to_owned(), id.clone());
        Ok(id)
    }
}
