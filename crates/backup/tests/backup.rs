//! `paseka-backup backup` into one repository against the fake restic of `tests/common`
//! (ADR-0118 sections 6, 8 and 11).

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use common::{Root, s, stderr, stdout, write};
use paseka_backup::spool::Spool;
use rusqlite::Connection;
use serde_json::{Value, json};

const SNAPSHOT: &str = "0123456789abcdef0123456789abcdef";
const SUMMARY: &str = "files_new=3 files_changed=1 files_unmodified=2 dirs_new=4 dirs_changed=0 data_added=1234 data_added_packed=567 total_files_processed=6 total_bytes_processed=4321 total_duration=0.5 snapshot_id=0123456789abcdef0123456789abcdef";
const KEY: &str = "synthetic-key-value-7f3a";

fn make_db(path: &Path) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let conn = Connection::open(path).expect("open");
    conn.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE IF NOT EXISTS t (x);")
        .expect("schema");
}

fn spool(root: &Root) -> PathBuf {
    root.dirs.cache.join("paseka-backup/spool")
}

fn repo(root: &Root) -> PathBuf {
    root.dirs.data().join("repo")
}

fn password(root: &Root) -> PathBuf {
    root.dirs.data().join("password")
}

/// An existing repository and its key, so that a run is not the first use.
fn initialised(root: &Root) {
    write(&repo(root).join("config"), "");
    write(&password(root), KEY);
}

/// `backup.toml` without the core's manifest and one manifest of module `example`.
fn manifest(root: &Root, backup: &str, states: &str) {
    root.backup_toml(&format!("[backup]\ncore = false\n{backup}"));
    root.manifest("m.toml", states);
}

fn state(path: &Path, kind: &str, extra: &str) -> String {
    format!(
        "[[state]]\nmodule = \"example\"\npath = \"{}\"\nkind = \"{kind}\"\n{extra}",
        s(path)
    )
}

/// The lines of a recorded file of call `n`.
fn lines(root: &Root, name: &str, n: usize) -> Vec<String> {
    root.recorded(name, n).lines().map(str::to_owned).collect()
}

fn backup_argv(root: &Root, host: &str) -> Vec<String> {
    let spool = spool(root);
    [
        "--repo",
        &s(&repo(root)),
        "backup",
        "--json",
        "--files-from-verbatim",
        &s(&spool.join(".files-from")),
        "--exclude-file",
        &s(&spool.join(".excludes")),
        "--tag",
        "nightly",
        "--host",
        host,
        "--group-by",
        "host,tags",
        "--compression",
        "auto",
        "--retry-lock",
        "10m",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn live(db: &Path) -> Vec<String> {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| format!("{}{suffix}", s(db)))
        .collect()
}

#[test]
fn a_run_gives_restic_the_backup_argv_both_lists_and_prints_the_summary_and_final_line() {
    let root = Root::new();
    initialised(&root);
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    let dollar = root.srv.join("cost$HOME");
    write(&dollar.join("b.txt"), "b");
    let settings = root.srv.join("settings.json");
    write(&settings, "{}");
    let db = root.srv.join("app.db");
    make_db(&db);
    let absent = root.srv.join("absent.json");
    manifest(
        &root,
        "host = \"example-host\"\n",
        &[
            state(&notes, "dir", "exclude = [\"*.lock\"]\n"),
            state(&dollar, "dir", "exclude = [\"tmp\"]\n"),
            state(&settings, "file", ""),
            state(&db, "sqlite", ""),
            state(&absent, "file", "optional = true\n"),
        ]
        .join("\n"),
    );

    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let spool = spool(&root);
    assert_eq!(
        root.restic_calls(),
        [
            vec!["version".to_owned()],
            backup_argv(&root, "example-host")
        ]
    );
    assert_eq!(
        lines(&root, "files-from", 2),
        [
            s(&notes),
            s(&dollar),
            s(&settings),
            s(&spool.join("example/app.db")),
            s(&spool.join("manifest.json")),
        ]
    );
    let mut excludes = vec![
        format!("{}/*.lock", s(&notes)),
        format!("{}/cost$$HOME/tmp", s(&root.srv)),
    ];
    excludes.extend(live(&db));
    assert_eq!(lines(&root, "excludes", 2), excludes);
    assert!(!spool.join(".files-from").exists());
    assert!(!spool.join(".excludes").exists());

    let lines = stdout(&out);
    assert!(lines.contains(&format!(
        "skipped file example {}: it does not exist",
        s(&absent)
    )));
    assert!(
        lines.contains(&format!("backup local: {SUMMARY}")),
        "{lines:?}"
    );
    assert!(lines.contains(&"backup local restic: using parent snapshot 89abcdef".to_owned()));
    let last = lines.last().expect("final line");
    assert!(
        last.starts_with("done in ")
            && last.contains(" s, 0 failures, read ")
            && last.contains(" B, children read ")
            && last.contains(", VmHWM "),
        "{last}"
    );
}

#[test]
fn restic_gets_the_password_only_as_a_file_and_none_of_the_parents_restic_variables() {
    let root = Root::new();
    initialised(&root);
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    manifest(&root, "", &state(&notes, "dir", ""));
    let parent = [
        ("RESTIC_PASSWORD", "synthetic-parent-password"),
        ("RESTIC_PASSWORD_COMMAND", "echo synthetic-parent-command"),
        ("RESTIC_REPOSITORY", "/srv/example/other-repo"),
        ("RESTIC_REPOSITORY_FILE", "/srv/example/other-repo-file"),
        ("RESTIC_PASSWORD_FILE", "/srv/example/other-password"),
    ];
    let out = root.run_with(&["backup"], &parent);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let calls = root.restic_calls();
    assert_eq!(calls.len(), 2);
    for n in 1..=calls.len() {
        let env = lines(&root, "env", n);
        assert!(env.contains(&format!("RESTIC_PASSWORD_FILE={}", s(&password(&root)))));
        assert!(env.contains(&format!(
            "RESTIC_CACHE_DIR={}",
            s(&root.dirs.cache.join("paseka-backup/restic"))
        )));
        assert!(env.contains(&format!(
            "PATH={}:{}:/usr/bin:/bin",
            s(&root.dirs.home.join(".local/bin")),
            s(&root.bin)
        )));
        for (name, _) in &parent[..4] {
            assert!(
                !env.iter().any(|l| l.starts_with(&format!("{name}="))),
                "{name} in {env:?}"
            );
        }
        assert!(!root.recorded("env", n).contains(KEY));
        assert!(!root.recorded("argv", n).contains(KEY));
    }
    assert!(!String::from_utf8_lossy(&out.stdout).contains(KEY));
    assert!(!stderr(&out).contains(KEY));
}

#[test]
fn first_use_writes_a_0600_hex_key_and_initialises_the_local_repository() {
    let root = Root::new();
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    manifest(&root, "", &state(&notes, "dir", ""));
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let key = fs::read_to_string(password(&root)).expect("key");
    assert_eq!(key.len(), 64);
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(
        fs::metadata(password(&root)).expect("key").mode() & 0o777,
        0o600
    );
    assert_eq!(
        root.restic_calls(),
        [
            vec!["version".to_owned()],
            vec!["--repo".to_owned(), s(&repo(&root)), "init".to_owned()],
            backup_argv(&root, "paseka"),
        ]
    );
    let lines = stdout(&out);
    assert!(lines.contains(&format!(
        "password {}: written for the first use",
        s(&password(&root))
    )));
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("init local: {} (", s(&repo(&root))))),
        "{lines:?}"
    );
    for n in 1..=3 {
        assert!(!root.recorded("env", n).contains(&key));
        assert!(!root.recorded("argv", n).contains(&key));
    }
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&key));

    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(password(&root)).expect("key"), key);
    let calls = root.restic_calls();
    assert_eq!(
        calls[3..],
        [vec!["version".to_owned()], backup_argv(&root, "paseka")]
    );
}

#[test]
fn a_missing_password_outside_first_use_restic_missing_or_older_fail_before_a_repository_call() {
    let root = Root::new();
    manifest(&root, "", "");
    write(&repo(&root).join("config"), "");
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: password: {} does not exist, and a repository is not a new local one\n",
                s(&password(&root))
            )
        )
    );
    assert_eq!(root.restic_calls(), [vec!["version".to_owned()]]);
    assert!(!password(&root).exists());

    write(&password(&root), KEY);
    root.fake_restic(&root.bin, "0.15.2");
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: restic: {} is version 0.15.2, older than 0.16.0\n",
                s(&root.bin.join("restic"))
            )
        )
    );
    assert!(root.restic_calls().iter().all(|c| c == &["version"]));

    let local_bin = root.dirs.home.join(".local/bin");
    root.fake_restic(&local_bin, "0.16.0");
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    fs::remove_file(local_bin.join("restic")).expect("rm");
    fs::remove_file(root.bin.join("restic")).expect("rm");
    let calls = root.restic_calls().len();
    let bin = s(&root.bin);
    let out = root.run_with(&["backup"], &[("PATH", &bin)]);
    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: restic: not found in {} or on PATH\n",
                s(&local_bin)
            )
        )
    );
    assert_eq!(root.restic_calls().len(), calls);
}

#[test]
fn a_held_lock_refuses_the_run_with_one_line_before_restic() {
    let root = Root::new();
    initialised(&root);
    manifest(&root, "", "");
    let held = Spool::open(&spool(&root)).expect("first run");
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: spool: {} is locked by another run\n",
                s(&spool(&root))
            )
        )
    );
    assert_eq!(root.restic_calls(), Vec::<Vec<String>>::new());
    drop(held);
}

#[test]
fn a_missing_required_state_fails_the_run_and_the_rest_is_still_backed_up() {
    let root = Root::new();
    initialised(&root);
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    let gone = root.srv.join("single.json");
    manifest(
        &root,
        "",
        &[state(&notes, "dir", ""), state(&gone, "file", "")].join("\n"),
    );
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            format!(
                "paseka-backup: plan: missing file example {}: it does not exist\n",
                s(&gone)
            )
        )
    );
    assert_eq!(root.restic_calls()[1], backup_argv(&root, "paseka"));
    assert_eq!(
        lines(&root, "files-from", 2),
        [s(&notes), s(&spool(&root).join("manifest.json"))]
    );
    let lines = stdout(&out);
    assert!(lines.contains(&format!("backup local: {SUMMARY}")));
    assert!(
        lines.last().is_some_and(|l| l.contains(" s, 1 failures, ")),
        "{lines:?}"
    );
}

#[test]
fn restic_exit_3_is_a_failure_whose_snapshot_counts_and_another_exit_a_failure() {
    let root = Root::new();
    initialised(&root);
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    manifest(&root, "", &state(&notes, "dir", ""));
    let out = root.run_with(&["backup"], &[("FAKE_RESTIC_EXIT", "3")]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            format!(
                "paseka-backup: backup: local: restic exited 3, some files could not be read; snapshot {SNAPSHOT} still counts\n"
            )
        )
    );
    let lines = stdout(&out);
    assert!(lines.contains(
        &r#"backup local error: {"message_type":"error","error":{"message":"permission denied"},"during":"archival","item":"/srv/example/locked"}"#
            .to_owned()
    ), "{lines:?}");
    assert!(lines.contains(&format!("backup local: {SUMMARY}")));
    assert!(!spool(&root).join(".files-from").exists());

    let out = root.run_with(&["backup"], &[("FAKE_RESTIC_EXIT", "1")]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            "paseka-backup: backup: local: restic exited 1\n".to_owned()
        )
    );
    assert!(!spool(&root).join(".excludes").exists());
}

fn manifest_json(root: &Root) -> Value {
    serde_json::from_slice(&fs::read(spool(root).join("manifest.json")).expect("manifest"))
        .expect("json")
}

fn entry(spool_name: &str, source: &Path) -> Value {
    json!({"spool": spool_name, "source": s(source), "kind": "sqlite", "module": "example"})
}

#[test]
fn manifest_json_is_rewritten_only_on_change_and_stale_spool_files_are_deleted() {
    let root = Root::new();
    initialised(&root);
    let a = root.srv.join("a.db");
    let b = root.srv.join("b.db");
    make_db(&a);
    make_db(&b);
    let both = [
        state(&a, "sqlite", ""),
        state(&b, "sqlite", "optional = true\n"),
    ]
    .join("\n");
    manifest(&root, "", &both);
    let spool = spool(&root);
    let file = spool.join("manifest.json");

    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        manifest_json(&root),
        json!({"files": [entry("example/a.db", &a), entry("example/b.db", &b)]})
    );
    assert_eq!(fs::metadata(&file).expect("manifest").mode() & 0o777, 0o600);
    assert!(stdout(&out).contains(&format!("manifest {}: 2 files, written", s(&file))));
    assert!(stdout(&out).contains(&"stale: removed 0 spool files and 0 fingerprints".to_owned()));
    let first = fs::metadata(&file).expect("manifest");

    let out = root.run(&["backup"]);
    assert!(stdout(&out).contains(&format!("manifest {}: 2 files, unchanged", s(&file))));
    let again = fs::metadata(&file).expect("manifest");
    assert_eq!(
        (again.ino(), again.mtime(), again.mtime_nsec()),
        (first.ino(), first.mtime(), first.mtime_nsec())
    );

    fs::remove_file(&b).expect("rm b");
    write(&spool.join("old/left.db"), "a module no state names");
    write(
        &spool.join("example/.app.db.tmp-1"),
        "a copy of a run that died",
    );
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&"stale: removed 3 spool files and 1 fingerprints".to_owned()),
        "{:?}",
        stdout(&out)
    );
    assert_eq!(
        manifest_json(&root),
        json!({"files": [entry("example/a.db", &a)]})
    );
    assert!(!spool.join("old").exists());
    assert!(!spool.join("example/b.db").exists());
    assert!(!spool.join("example/.app.db.tmp-1").exists());
    let store: Value =
        serde_json::from_slice(&fs::read(spool.join(".fingerprints.json")).expect("store"))
            .expect("json");
    let keys: Vec<&String> = store.as_object().expect("object").keys().collect();
    assert_eq!(keys, ["example/a.db"]);
    let n = root.restic_calls().len();
    assert_eq!(
        lines(&root, "files-from", n),
        [s(&spool.join("example/a.db")), s(&file)]
    );
}

#[test]
fn a_declared_database_reached_through_a_linked_directory_is_copied_once() {
    let root = Root::new();
    initialised(&root);
    let real = root.srv.join("real");
    let db = real.join("app.db");
    make_db(&db);
    let link = root.srv.join("link");
    symlink(&real, &link).expect("symlink");
    let declared = link.join("app.db");
    manifest(
        &root,
        "",
        &[
            state(&real, "dir", "scan_sqlite = true\n"),
            state(&declared, "sqlite", ""),
        ]
        .join("\n"),
    );
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let copied: Vec<String> = stdout(&out)
        .into_iter()
        .filter(|l| l.starts_with("copied "))
        .collect();
    assert_eq!(copied.len(), 1, "{copied:?}");
    assert!(copied[0].starts_with(&format!("copied {} -> ", s(&declared))));
    assert!(!spool(&root).join("example/.found").exists());
    let excludes = lines(&root, "excludes", 2);
    for pattern in live(&declared).iter().chain(&live(&db)) {
        assert!(excludes.contains(pattern), "{pattern} not in {excludes:?}");
    }
}

#[test]
fn a_blank_at_the_end_of_an_excluded_path_stays_in_the_exclude_file() {
    let root = Root::new();
    initialised(&root);
    let scan = root.srv.join("scan");
    let db = scan.join("trail.db ");
    make_db(&db);
    manifest(&root, "", &state(&scan, "dir", "scan_sqlite = true\n"));
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let excludes = lines(&root, "excludes", 2);
    assert_eq!(excludes[0], format!("{}/trail.db[ ]", s(&scan)));
    assert_eq!(excludes[1], format!("{}/trail.db -wal", s(&scan)));
}

#[test]
fn the_walks_unreadable_lines_appear_in_the_runs_output() {
    let root = Root::new();
    initialised(&root);
    let scan = root.srv.join("scan");
    let closed = scan.join("closed");
    write(&closed.join("x.db"), "");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read_dir(&closed).is_ok() {
        // The account reads any directory, as root does; there is nothing unreadable to show.
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).expect("chmod");
        return;
    }
    manifest(&root, "", &state(&scan, "dir", "scan_sqlite = true\n"));
    let out = root.run(&["backup"]);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).expect("chmod");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&format!(
            "unreadable {}: Permission denied (os error 13)",
            s(&closed)
        )),
        "{:?}",
        stdout(&out)
    );
}
