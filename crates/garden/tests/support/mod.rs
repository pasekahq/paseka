//! Helpers the garden's integration tests share: a clock the test sets, a scratch directory, a
//! lexical garden and the entity, fact and seedbed candidate builders.
//! A test file adds its own methods to [`Scratch`] in an `impl Scratch` block of its own.

// Each test crate compiles this module and uses only a subset of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use paseka_garden::api::{ApiConfig, Garden, Hybrid};
use paseka_garden::miss::ProducerKey;
use paseka_garden::model::{
    Attrs, Entity, EntityId, EntityKind, Fact, FactId, Provenance, Sensitivity, SourceKind,
    TtlKind, VisitAttrs,
};
use paseka_garden::rerank::NoReranker;
use paseka_garden::store::Store;
use paseka_garden::wire::c7;
use paseka_garden::worker::Clock;

/// A clock the test sets, shared by every clone (the request path and the worker).
#[derive(Clone, Default)]
pub(crate) struct Fake(pub(crate) Rc<Cell<i64>>);

impl Fake {
    pub(crate) fn at(t: i64) -> Self {
        Self(Rc::new(Cell::new(t)))
    }
}

impl Clock for Fake {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

/// A fresh 0700 directory short enough for a socket path, removed on drop.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let temp = std::env::temp_dir();
        let base = if temp.as_os_str().len() <= 48 {
            temp
        } else {
            PathBuf::from("/tmp")
        };
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("paseka-garden-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn store(&self) -> PathBuf {
        self.0.join("garden.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The C7 garden of the people `(id, name)` and `facts`, without an embedder or reranker, so
/// retrieval and hints are lexical.
pub(crate) fn lexical_garden(people: &[(&str, &str)], facts: &[Fact]) -> Garden {
    let mut store = Store::open_in_memory().unwrap();
    for (id, name) in people {
        store
            .upsert_entity(&entity(id, EntityKind::Person, name, &[]))
            .unwrap();
    }
    store.insert_facts(facts).unwrap();
    Garden::new(
        store,
        Hybrid::new(None, Box::new(NoReranker)),
        ApiConfig::default(),
        ProducerKey::from_bytes(&[0x5a; 32]).unwrap(),
    )
}

/// A public entity without a domain or attributes.
pub(crate) fn entity(id: &str, kind: EntityKind, name: &str, aliases: &[&str]) -> Entity {
    Entity {
        id: EntityId(id.into()),
        kind,
        name: name.into(),
        aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        domain: None,
        attrs: Attrs::None,
    }
}

/// A current, open-ended, public personal fact about `e` the owner said at `recorded_at`.
pub(crate) fn fact(id: &str, e: &str, text: &str, valid_from: i64, recorded_at: i64) -> Fact {
    Fact {
        id: FactId(id.into()),
        entity: EntityId(e.into()),
        text: text.into(),
        domain: None,
        attribute: None,
        ttl: TtlKind::Personal,
        valid_from,
        valid_to: None,
        recorded_at,
        superseded_at: None,
        superseded_by: None,
        provenance: Provenance {
            kind: SourceKind::Owner,
            source_ref: format!("msg:{id}"),
            observed_at: recorded_at,
            quote: None,
            proof_count: 1,
        },
        expires_at: None,
        sensitivity: Sensitivity::Public,
        confidence: 1.0,
    }
}

/// `fact` setting the single-valued `attribute`.
pub(crate) fn attributed(attribute: &str, fact: Fact) -> Fact {
    Fact {
        attribute: Some(attribute.into()),
        ..fact
    }
}

/// The visit `v-1` of `place` at `1_800_000_000` with `with`, rated 4.
pub(crate) fn visit_with(place: &str, with: &[&str]) -> Entity {
    Entity {
        attrs: Attrs::Visit(VisitAttrs {
            place: EntityId(place.into()),
            at: 1_800_000_000,
            rating: Some(4),
            with: with.iter().map(|w| EntityId((*w).into())).collect(),
        }),
        ..entity("v-1", EntityKind::Visit, "Lunch at Lumen", &[])
    }
}

/// A candidate about the entity named `Mira` from `msg:7`, as `source` said it.
pub(crate) fn candidate(text: &str, source: c7::SourceKind) -> c7::ProposeRequest {
    c7::ProposeRequest {
        fact: text.into(),
        entity: Some("Mira".into()),
        source_ref: "msg:7".into(),
        valid_from: None,
        kind: None,
        domain: None,
        attribute: None,
        valid_to: None,
        source_kind: Some(source),
        observed_at: None,
        confidence: None,
        ttl_kind: None,
        secret_ref: None,
        private: None,
        pin: None,
    }
}

/// One entity of a merge as `merge_review` and `merge_undo` name it.
pub(crate) fn merge_party(entity: &str, name: &str) -> c7::MergeParty {
    c7::MergeParty {
        entity: entity.into(),
        name: name.into(),
    }
}

/// The entity id `id`.
pub(crate) fn entity_id(id: &str) -> EntityId {
    EntityId(id.into())
}
