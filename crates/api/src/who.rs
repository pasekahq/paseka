//! Who the ids and names of an answer are now (ADR-0130 section 4): the garden's C7 `people_now`
//! and `people_named`, asked for all of an answer together and within one bounded wait.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c7::{
    EntityStatus, NameStatus, PeopleNamedRequest, PeopleNamedResponse, PeopleNowRequest,
    PeopleNowResponse, PersonNow,
};
use serde_json::{Value, json};

use crate::host::Refusal;
use crate::people;

/// The most ids of one `people_now`, C7's bound.
pub const MAX_IDS: usize = 200;
/// The most names of one `people_named`, C7's bound.
pub const MAX_NAMES: usize = 50;
/// The longest all calls of the garden for one answer take together.
pub const WAIT: Duration = Duration::from_secs(3);

/// The garden as one answer asks it, and the people it told of.
pub struct Garden<'a> {
    socket: Option<&'a Path>,
    left: Duration,
    /// The id of the live person that each known id stands for.
    live: BTreeMap<String, String>,
    /// The live people by their ids.
    people: BTreeMap<String, PersonNow>,
}

impl<'a> Garden<'a> {
    /// The garden at `socket`, or none configured, with [`WAIT`] ahead of it.
    pub fn new(socket: Option<&'a Path>) -> Self {
        Self {
            socket,
            left: WAIT,
            live: BTreeMap::new(),
            people: BTreeMap::new(),
        }
    }

    /// Learns whom each of `ids` stands for, asking only for those not known yet.
    ///
    /// # Errors
    /// `not_configured` without a garden, else as [`people::answer`].
    pub fn learn<'i>(&mut self, ids: impl IntoIterator<Item = &'i str>) -> Result<(), Refusal> {
        let unknown: BTreeSet<&str> = ids
            .into_iter()
            .filter(|id| !self.live.contains_key(*id))
            .collect();
        let unknown: Vec<&str> = unknown.into_iter().collect();
        for asked in unknown.chunks(MAX_IDS) {
            let answer = self.call(
                "people_now",
                serde_json::to_value(PeopleNowRequest {
                    entities: owned(asked),
                }),
            )?;
            let now = serde_json::from_value(answer).map_err(|_| people::not_c7())?;
            self.keep(asked, now)?;
        }
        Ok(())
    }

    /// Keeps the answer `now` to the ids `asked`.
    fn keep(&mut self, asked: &[&str], now: PeopleNowResponse) -> Result<(), Refusal> {
        if now.answers.len() != asked.len() {
            return Err(people::not_c7());
        }
        for person in now.people {
            for id in person.merged.iter().chain([&person.entity]) {
                self.live.insert(id.clone(), person.entity.clone());
            }
            self.people.insert(person.entity.clone(), person);
        }
        for (id, answer) in asked.iter().zip(now.answers) {
            match (answer.status, answer.entity) {
                (EntityStatus::Person, Some(entity)) if self.people.contains_key(&entity) => {
                    self.live.insert((*id).to_owned(), entity);
                }
                (EntityStatus::Unknown | EntityStatus::NotPerson, None) => {}
                _ => return Err(people::not_c7()),
            }
        }
        Ok(())
    }

    /// The live person the learned `id` stands for; none for an id of no person.
    pub fn person(&self, id: &str) -> Option<&PersonNow> {
        self.people.get(self.live.get(id)?)
    }

    /// The `entity` and `name` of the people the learned `ids` stand for, each person once and the
    /// owner left out.
    pub fn shown(&self, ids: &[&str]) -> Value {
        let mut seen = BTreeSet::new();
        ids.iter()
            .filter_map(|id| self.person(id))
            .filter(|person| !person.owner && seen.insert(person.entity.as_str()))
            .map(|person| json!({"entity": person.entity, "name": person.name}))
            .collect()
    }

    /// The id of the one person each of `names` names; a name of nobody, of several people or of
    /// the owner is left out.
    ///
    /// # Errors
    /// As [`Garden::learn`].
    pub fn named(&mut self, names: &[&str]) -> Result<BTreeMap<String, String>, Refusal> {
        let distinct: BTreeSet<&str> = names.iter().copied().collect();
        let distinct: Vec<&str> = distinct.into_iter().collect();
        let mut found = BTreeMap::new();
        for asked in distinct.chunks(MAX_NAMES) {
            let answer = self.call(
                "people_named",
                serde_json::to_value(PeopleNamedRequest {
                    names: owned(asked),
                }),
            )?;
            let told: PeopleNamedResponse =
                serde_json::from_value(answer).map_err(|_| people::not_c7())?;
            if told.answers.len() != asked.len() {
                return Err(people::not_c7());
            }
            for (name, answer) in asked.iter().zip(told.answers) {
                let person = match (answer.status, answer.person) {
                    (NameStatus::Known, Some(person)) => Some(person),
                    (NameStatus::Unknown | NameStatus::Ambiguous, None) => None,
                    _ => return Err(people::not_c7()),
                };
                if let Some(person) = person.filter(|person| !person.owner) {
                    found.insert((*name).to_owned(), person.entity);
                }
            }
        }
        Ok(found)
    }

    /// One C7 call within the time left, which it takes from.
    fn call(
        &mut self,
        method: &str,
        input: Result<Value, serde_json::Error>,
    ) -> Result<Value, Refusal> {
        let socket = self.socket.ok_or_else(people::not_configured)?;
        let input = input.map_err(|e| Refusal::new("internal", format!("the request: {e}")))?;
        let started = Instant::now();
        let answer = people::call(socket, method, &input, self.left);
        self.left = self.left.saturating_sub(started.elapsed());
        answer
    }
}

fn owned(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}
