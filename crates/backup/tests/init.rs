//! `paseka-backup init` against the fake restic of `tests/common` (ADR-0118 sections 2 and 8).

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{KEY, Root, s, stderr, stdout, write};
use paseka_backup::age::read_key;

fn repository(name: &str, path: &Path, extra: &str) -> String {
    format!(
        "[[repository]]\nname = \"{name}\"\nurl = \"{}\"\n{extra}\n",
        s(path)
    )
}

/// A restic call on the repository at `path` with `args`.
fn on(path: &Path, args: &[&str]) -> Vec<String> {
    let mut call = vec!["--repo".to_owned(), s(path)];
    call.extend(args.iter().map(|a| (*a).to_owned()));
    call
}

/// The stdout lines of `init` with their durations cut.
fn lines(out: &std::process::Output) -> Vec<String> {
    stdout(out)
        .into_iter()
        .map(|line| match line.rfind(" (") {
            Some(at) if line.ends_with(" ms)") => line[..at].to_owned(),
            _ => line,
        })
        .collect()
}

#[test]
fn init_writes_the_key_only_when_absent_and_creates_only_missing_repositories_with_their_sources_chunker_parameters()
 {
    let root = Root::new();
    let repos = root.path.join("repos");
    let (a, b, c) = (repos.join("a"), repos.join("b"), repos.join("c"));
    write(&c.join("config"), "");
    root.backup_toml(
        &[
            repository("a", &a, ""),
            repository("b", &b, "copy_from = \"a\""),
            repository("c", &c, ""),
        ]
        .concat(),
    );
    let out = root.run(&["init"]);
    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    let password = s(&root.password());
    let age_key = root.dirs.data().join("age-identity");
    assert_eq!(
        lines(&out),
        [
            format!("password {password}: written"),
            format!("age key {}: written", s(&age_key)),
            format!("init a: {} created", s(&a)),
            format!("init b: {} created", s(&b)),
            format!("init c: {} exists", s(&c)),
        ]
    );
    assert_eq!(
        root.restic_calls(),
        [
            vec!["version".to_owned()],
            on(&a, &["cat", "config", "--retry-lock", "10m"]),
            on(&a, &["init"]),
            on(&b, &["cat", "config", "--retry-lock", "10m"]),
            on(
                &b,
                &[
                    "init",
                    "--from-repo",
                    &s(&a),
                    "--from-password-file",
                    &password,
                    "--copy-chunker-params",
                ]
            ),
            on(&c, &["cat", "config", "--retry-lock", "10m"]),
        ]
    );
    let key = fs::read_to_string(root.password()).expect("key");
    assert_eq!(key.len(), 64);
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(
        fs::metadata(root.password())
            .expect("key")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&key));
    let identity = read_key(&age_key).expect("age key").identity;
    assert_eq!(
        fs::metadata(&age_key)
            .expect("age key")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&identity));
    assert!(
        root.restic_calls()
            .iter()
            .flatten()
            .all(|a| !a.contains(&identity))
    );

    let out = root.run(&["init"]);
    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    assert_eq!(
        lines(&out),
        [a.clone(), b.clone(), c.clone()]
            .iter()
            .zip(["a", "b", "c"])
            .map(|(path, name)| format!("init {name}: {} exists", s(path)))
            .collect::<Vec<_>>()
    );
    assert_eq!(fs::read_to_string(root.password()).expect("key"), key);
    assert_eq!(read_key(&age_key).expect("age key").identity, identity);
    assert_eq!(
        root.restic_calls()[6..],
        [
            vec!["version".to_owned()],
            on(&a, &["cat", "config", "--retry-lock", "10m"]),
            on(&b, &["cat", "config", "--retry-lock", "10m"]),
            on(&c, &["cat", "config", "--retry-lock", "10m"]),
        ]
    );
}

#[test]
fn an_existing_key_is_kept_and_a_repository_that_fails_init_fails_the_command_while_the_next_is_created()
 {
    let root = Root::new();
    write(&root.password(), KEY);
    let repos = root.path.join("repos");
    let (a, b) = (repos.join("a"), repos.join("b"));
    root.backup_toml(&[repository("a", &a, ""), repository("b", &b, "")].concat());
    let out = root.run_with(&["init"], &[("FAKE_RESTIC_FAIL_REPOS", &s(&a))]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            "paseka-backup: init: a: restic exited 1\n".to_owned()
        )
    );
    assert_eq!(
        lines(&out),
        [
            format!(
                "age key {}: written",
                s(&root.dirs.data().join("age-identity"))
            ),
            format!(
                "init a restic: Fatal: unable to open repository at {}",
                s(&a)
            ),
            format!("init b: {} created", s(&b)),
        ]
    );
    assert_eq!(
        root.restic_calls(),
        [
            vec!["version".to_owned()],
            on(&a, &["cat", "config", "--retry-lock", "10m"]),
            on(&a, &["init"]),
            on(&b, &["cat", "config", "--retry-lock", "10m"]),
            on(&b, &["init"]),
        ]
    );
    assert_eq!(fs::read_to_string(root.password()).expect("key"), KEY);
    assert!(b.join("config").exists());
}

#[test]
fn an_age_key_under_a_backed_up_dir_state_is_refused_at_that_state() {
    let root = Root::new();
    let age_key = root.dirs.data().join("age-identity");
    let manifest = root.manifest("m.toml", &common::state(&age_key, "dir", ""));

    let out = root.run(&["init"]);

    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            format!(
                "paseka-backup: config: {} line 1: the default age key {} lies under the dir \
                 state {}\n",
                s(&manifest),
                s(&age_key),
                s(&age_key)
            )
        )
    );
    assert!(!age_key.exists() && root.restic_calls().is_empty());
}
