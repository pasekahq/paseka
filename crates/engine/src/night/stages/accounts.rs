//! The Telegram user ids of the people the garden knows already (ADR-0186 section 10): those of the
//! private chats of the whole stock, chats of finished units included. A chat is told by
//! [`super::counterpart`], a person by their name, and an id goes to the garden only with a fact
//! of theirs from that chat.

use std::collections::{HashMap, HashSet};

use super::counterpart::{Chats, Private, telegram_user, unreadable};
use super::{Fail, Night, Repeat};
use crate::night::client::{self, Archive, Garden};
use crate::wire::c7::{
    FactsPart, NameStatus, PeopleNamedRequest, PersonFactsRequest, PersonIdentifierRequest,
    PersonIdentifierStatus, PersonRef,
};
use crate::wire::c10::ReadRequest;

/// Most names of one C7 `people_named`.
const NAMES: usize = 50;
/// The newest current facts of a person whose sources are looked at.
const FACTS: u64 = 50;

/// A Telegram user whose private chats lead to people the garden knows.
struct Account<'a> {
    id: &'a str,
    chats: Vec<&'a Private>,
    /// Each of those people once.
    people: Vec<&'a PersonRef>,
}

/// Whether the garden says that `person` holds no Telegram id and may be given one.
fn lacks_account(person: &PersonRef) -> bool {
    !person.owner && person.has_account == Some(false)
}

/// `answer`, or `None` for a refusal that is `expected`.
fn unless<T>(
    answer: Result<T, client::Error>,
    expected: fn(&client::Error) -> bool,
) -> Result<Option<T>, client::Error> {
    match answer {
        Err(e) if expected(&e) => Ok(None),
        answer => answer.map(Some),
    }
}

/// Whether the garden answered that it has no such person, or no such method.
fn unknown(e: &client::Error) -> bool {
    e.status() == Some(404)
}

impl Night<'_> {
    /// Gives the garden the Telegram id of each person it knows without one whom a private chat of
    /// `seen`, the chats of `sources`, is with. An id that leads to two people and a person two ids
    /// lead to get none.
    #[cold]
    pub(super) fn identify_known(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        sources: &[String],
        seen: &mut Chats,
    ) -> Result<(), Fail> {
        let mut private = self.private_chats(archive, seen)?;
        crate::sort::sort_by(&mut private, |a, b| a.id.cmp(&b.id));
        let known = self.known_people(garden, &private)?;
        let mut found: Vec<Account<'_>> = Vec::new();
        for same in private.chunk_by(|a, b| a.id == b.id) {
            let lacking = same
                .iter()
                .flat_map(|chat| &chat.names)
                .any(|name| known.get(name).is_some_and(lacks_account));
            if lacking {
                found.push(self.account(archive, seen, same, &known)?);
            }
        }
        let mut claims: HashMap<&str, usize> = HashMap::new();
        for person in found.iter().flat_map(|account| &account.people) {
            *claims.entry(&person.entity).or_default() += 1;
        }
        for account in &found {
            let &[person] = account.people.as_slice() else {
                continue;
            };
            if !lacks_account(person) || claims.get(person.entity.as_str()) != Some(&1) {
                continue;
            }
            let entity = &person.entity;
            let Some(source_ref) = self.proof(garden, archive, sources, entity, &account.chats)?
            else {
                continue;
            };
            let request = PersonIdentifierRequest {
                entity: entity.clone(),
                identifier: telegram_user(account.id),
                source_ref,
            };
            let told = self.send(Repeat::Always, || {
                unless(garden.person_identifier(&request), unknown)
            })?;
            let written = told.is_some_and(|t| t.status == PersonIdentifierStatus::Written);
            self.totals.accounts_written += u64::from(written);
        }
        Ok(())
    }

    /// The people the garden knows without doubt among the names of `private`, by name.
    #[cold]
    fn known_people(
        &mut self,
        garden: &Garden,
        private: &[Private],
    ) -> Result<HashMap<String, PersonRef>, Fail> {
        let mut once = HashSet::new();
        let asked: Vec<&String> = private
            .iter()
            .flat_map(|chat| &chat.names)
            .filter(|&name| once.insert(name))
            .collect();
        let mut known = HashMap::new();
        for part in asked.chunks(NAMES) {
            let request = PeopleNamedRequest {
                names: part.iter().copied().cloned().collect(),
            };
            let told = self.send(Repeat::Always, || {
                unless(garden.people_named(&request), unknown)
            })?;
            let Some(told) = told else {
                break;
            };
            for (name, answer) in request.names.into_iter().zip(told.answers) {
                if answer.status == NameStatus::Known
                    && let Some(person) = answer.person
                {
                    known.insert(name, person);
                }
            }
        }
        Ok(known)
    }

    /// The account the chats `same`, all of one id, are with, and whom of `known` they lead to.
    fn account<'a>(
        &mut self,
        archive: &Archive,
        seen: &mut Chats,
        same: &'a [Private],
        known: &'a HashMap<String, PersonRef>,
    ) -> Result<Account<'a>, Fail> {
        let mut account = Account {
            id: &same[0].id,
            chats: Vec::new(),
            people: Vec::new(),
        };
        for chat in same {
            let bearers = self.bearers(archive, seen, chat, known)?;
            if !bearers.is_empty() {
                account.chats.push(chat);
            }
            for person in bearers {
                if account.people.iter().all(|p| p.entity != person.entity) {
                    account.people.push(person);
                }
            }
        }
        Ok(account)
    }

    /// The source of the newest current fact of the person `entity` that is an item of one of the
    /// chats `private`, among their [`FACTS`] newest.
    #[cold]
    fn proof(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        sources: &[String],
        entity: &str,
        private: &[&Private],
    ) -> Result<Option<String>, Fail> {
        let request = PersonFactsRequest {
            entity: entity.to_owned(),
            part: FactsPart::Current,
            limit: Some(FACTS),
            offset: None,
        };
        let page = self.send(Repeat::Always, || {
            unless(garden.person_facts(&request), unknown)
        })?;
        let mut looked = HashSet::new();
        for fact in page.into_iter().flat_map(|page| page.facts) {
            let Some(id) = fact.source_ref.strip_prefix("archive:") else {
                continue;
            };
            if !looked.insert(id.to_owned()) {
                continue;
            }
            // The entries of an item come with any range of it.
            let request = ReadRequest {
                id: id.to_owned(),
                offset: Some(0),
                length: Some(1),
            };
            let item = self.send(Repeat::Always, || {
                unless(archive.read(&request), unreadable)
            })?;
            let proven = item.is_some_and(|item| {
                item.entries
                    .iter()
                    .any(|entry| private.iter().any(|chat| chat.holds(sources, entry)))
            });
            if proven {
                return Ok(Some(fact.source_ref));
            }
        }
        Ok(None)
    }
}
