//! Helpers the garden's integration tests share: a clock the test sets, a scratch directory and
//! the entity and fact builders.
//! A test file adds its own methods to [`Scratch`] in an `impl Scratch` block of its own.

// Each test crate compiles this module and uses only a subset of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use paseka_garden::model::{
    Attrs, Entity, EntityId, EntityKind, Fact, FactId, Provenance, Sensitivity, SourceKind, TtlKind,
};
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
