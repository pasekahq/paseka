//! `replica-watch` and `replica-check` (ADR-0118 section 16) through the binary, the fake
//! litestream and a fake `systemctl` of `tests/common`: the lag of the oldest unshipped change, the
//! shadow WAL that tells a checkpoint from a change, the episode of two bad checks in
//! a row, the `NRestarts` rule, the watch that cannot run, and the restore and check of each
//! replica after the spool lock.

mod common;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use paseka_backup::age::write_key;
use paseka_backup::config::duration_seconds;
use paseka_backup::replicate::{OFF, shadow_dir};
use paseka_backup::spool::Spool;
use rusqlite::Connection;

use common::{Core, Root, core, s, side, stderr, stdout};

/// The end of the fake litestream's generation, 2026-01-02T01:00:00Z.
const END: u64 = 1_767_315_600;
const UNIT: &str = "paseka-backup-replicate.service";

/// Replication on with the core's two databases, `extra` added to `[replication]`, and the age
/// key; both databases modified `lag` seconds after the replica's end.
fn replicating(root: &Root, extra: &str, lag: u64) -> Core {
    root.backup_toml(&format!("[replication]\nenabled = true\n{extra}"));
    let core = core(root);
    write_key(&root.dirs.data().join("age-identity")).expect("age key");
    for db in [&core.archive, &core.journal] {
        touch(db, END + lag);
    }
    core
}

/// Sets the modification time of `path`, made when absent, to `seconds` since 1970.
fn touch(path: &Path, seconds: u64) {
    File::options()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|f| f.set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
        .expect("set mtime");
}

fn watch(root: &Root) -> Output {
    root.run(&["replica-watch"])
}

/// The exit code, stdout lines and stderr of a run.
fn ended(out: &Output) -> (Option<i32>, Vec<String>, String) {
    (out.status.code(), stdout(out), stderr(out))
}

fn in_sync(lag: u64, restarts: u64) -> Vec<String> {
    vec![format!(
        "replica-watch: 2 databases within lag_alert 20m, the largest lag {lag} s; {UNIT} active, \
         NRestarts {restarts}"
    )]
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

/// A watch of replicas whose last segment is of `end`, in seconds since 1970.
fn watch_ending(root: &Root, end: u64) -> Output {
    let date = Command::new("date")
        .args(["-u", "-d", &format!("@{end}"), "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .expect("date");
    let end = String::from_utf8(date.stdout).expect("utf-8");
    root.run_with(
        &["replica-watch"],
        &[("FAKE_LITESTREAM_END", end.trim_end())],
    )
}

/// The lag a watch printed: of its good line, or of its first cause.
fn lag(out: &Output) -> u64 {
    let text = stdout(out).join("\n") + &stderr(out);
    let (_, rest) = text
        .split_once("the largest lag ")
        .or_else(|| text.split_once("lags its replica by "))
        .unwrap_or_else(|| panic!("no lag in {text}"));
    let (seconds, _) = rest.split_once(" s").expect("seconds");
    seconds.parse().expect("a number")
}

/// Makes the unshipped changes the last check left `seconds` older, as if it was that long ago.
fn age_unshipped(root: &Root, seconds: u64) {
    let file = root
        .dirs
        .cache
        .join("paseka-backup/replica-watch.unshipped");
    let text = fs::read_to_string(&file).expect("unshipped");
    let aged: Vec<String> = text
        .lines()
        .map(|line| {
            let (time, db) = line.split_once(' ').expect("a time and a database");
            let time: u64 = time.parse().expect("a time");
            format!("{} {db}\n", time - seconds)
        })
        .collect();
    fs::write(&file, aged.concat()).expect("write unshipped");
}

/// Litestream's shadow WAL of `db`: `frames` as the file of `index` in generation `0a`, last
/// written at `time`.
fn shadow_wal(db: &Path, index: u32, frames: &[u8], time: u64) {
    let dir = shadow_dir(db);
    common::write(&dir.join("generation"), "0a\n");
    let wal = dir.join(format!("generations/0a/wal/{index:08x}.wal"));
    common::write(&wal, frames);
    touch(&wal, time);
}

#[test]
fn lag_alert_reads_the_interval_syntax_of_sync_interval() {
    for (text, seconds) in [("90s", Some(90)), ("20m", Some(1200)), ("2h", Some(7200))] {
        assert_eq!(duration_seconds(text), seconds, "{text}");
    }
    for text in ["0m", "20", "20 m", "1d", "", "m", "1234567890s"] {
        assert_eq!(duration_seconds(text), None, "{text}");
    }
}

#[test]
fn a_write_after_an_idle_period_is_as_late_as_the_write_not_as_the_idle_period() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    root.fake_systemctl("active", 0);
    let now = now();
    touch(&core.archive, now - 12_000);
    touch(&side(&core.journal, "-wal"), now - 5);

    let out = watch_ending(&root, now - 12_000);

    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    assert!(stdout(&out)[0].starts_with("replica-watch: 2 databases within lag_alert 20m"));
    assert!((5..60).contains(&lag(&out)), "{:?}", stdout(&out));
    let generations = root
        .litestream_calls()
        .into_iter()
        .filter(|c| c[0] == "generations")
        .count();
    assert_eq!(generations, 2);
}

#[test]
fn a_change_left_unshipped_for_longer_than_lag_alert_is_a_cause() {
    let root = Root::new();
    let core = replicating(&root, "lag_alert = \"90s\"\n", 0);
    root.fake_systemctl("active", 0);
    let now = now();
    touch(&core.journal, now - 300);

    let behind = watch_ending(&root, now - 4000);
    let shipped = watch_ending(&root, now - 299);

    let late = lag(&behind);
    assert!((300..360).contains(&late), "{late}");
    assert_eq!(
        ended(&behind),
        (
            Some(0),
            vec![
                format!(
                    "replica-watch: paseka/engine.journal {} lags its replica by {late} s, above \
                     lag_alert 90s",
                    s(&core.journal)
                ),
                "replica-watch: one bad check; the next one in a row alerts".to_owned(),
            ],
            String::new()
        )
    );
    assert_eq!((shipped.status.code(), lag(&shipped)), (Some(0), 0));
}

#[test]
fn a_database_written_all_the_time_with_a_stuck_replica_alerts() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    root.fake_systemctl("active", 0);
    let end = now() - 7200;
    let mut checks = Vec::new();

    for _ in 0..3 {
        touch(&side(&core.journal, "-wal"), now() - 1);
        checks.push(watch_ending(&root, end));
        age_unshipped(&root, 1800);
    }

    let codes: Vec<_> = checks.iter().map(|c| c.status.code()).collect();
    assert_eq!(codes, [Some(0), Some(0), Some(1)]);
    assert!(lag(&checks[0]) < 60, "{:?}", stdout(&checks[0]));
    assert!(
        (1801..1860).contains(&lag(&checks[1])),
        "{:?}",
        stdout(&checks[1])
    );
    assert!(lag(&checks[2]) > 3600, "{}", stderr(&checks[2]));

    touch(&side(&core.journal, "-wal"), now() - 1);
    let moving = watch_ending(&root, now() - 100);
    assert_eq!(moving.status.code(), Some(0));
    assert!(
        stdout(&moving)[0].starts_with("replica-watch: the episode ended: "),
        "{:?}",
        stdout(&moving)
    );
}

#[test]
fn a_file_time_moved_without_a_new_frame_is_no_lag() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    root.fake_systemctl("active", 0);
    let now = now();
    let wal = side(&core.journal, "-wal");
    let conn = Connection::open(&core.journal).expect("open");
    conn.execute_batch("PRAGMA wal_autocheckpoint = 0; INSERT INTO items (body) VALUES ('one')")
        .expect("insert");
    let shipped = fs::read(&wal).expect("wal");
    shadow_wal(&core.journal, 0, b"an older index", now - 9000);
    shadow_wal(&core.journal, 0x0a, &shipped, now - 7200);
    let moved = |time| {
        touch(&core.journal, time);
        touch(&wal, time);
        watch_ending(&root, now - 7200)
    };

    let first = moved(now - 3000);
    let second = moved(now - 3000);
    assert_eq!(ended(&first), (Some(0), in_sync(0, 0), String::new()));
    assert_eq!(ended(&second), (Some(0), in_sync(0, 0), String::new()));

    // A transaction rolled back after its pages were spilled leaves frames without a commit.
    conn.execute_batch(
        "PRAGMA cache_size = 1; PRAGMA cache_spill = 1; BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         INSERT INTO items (body) SELECT hex(zeroblob(500)) FROM n;
         ROLLBACK",
    )
    .expect("roll back");
    assert!(fs::metadata(&wal).expect("wal").len() > shipped.len() as u64);
    assert_eq!(lag(&moved(now - 3000)), 0);

    conn.execute_batch("INSERT INTO items (body) VALUES ('two')")
        .expect("insert");
    let committed = moved(now - 3000);
    assert!(lag(&committed) >= 3000, "{:?}", stdout(&committed));
}

#[test]
fn a_wal_begun_anew_and_a_missing_one_count_by_the_file_time() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    root.fake_systemctl("active", 0);
    let now = now();
    let wal = side(&core.journal, "-wal");
    let conn = Connection::open(&core.journal).expect("open");
    conn.execute_batch("INSERT INTO items (body) VALUES ('one')")
        .expect("insert");
    shadow_wal(&core.journal, 0, &fs::read(&wal).expect("wal"), now - 7200);
    conn.execute_batch("PRAGMA wal_checkpoint(RESTART); INSERT INTO items (body) VALUES ('two')")
        .expect("checkpoint");
    let late = |what: &str| {
        for path in [&core.journal, &wal] {
            if path.exists() {
                touch(path, now - 3000);
            }
        }
        let out = watch_ending(&root, now - 7200);
        assert!(lag(&out) >= 3000, "{what}: {:?}", stdout(&out));
    };

    late("begun anew");
    conn.close().expect("close");
    assert!(!wal.exists());
    late("missing");
}

#[test]
fn a_database_modified_before_the_replicas_end_has_no_lag() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    touch(&core.archive, END - 3600);
    root.fake_systemctl("active", 0);

    assert_eq!(
        ended(&watch(&root)),
        (Some(0), in_sync(0, 0), String::new())
    );
}

#[test]
fn only_the_second_bad_check_in_a_row_alerts_and_a_good_one_ends_the_episode() {
    let root = Root::new();
    replicating(&root, "", 10);
    root.fake_systemctl("inactive", 0);
    let cause = format!("{UNIT} is inactive, not active");

    let first = watch(&root);
    let second = watch(&root);
    let third = watch(&root);
    root.fake_systemctl("active", 0);
    let good = watch(&root);
    let after = watch(&root);

    assert_eq!(
        ended(&first),
        (
            Some(0),
            vec![
                format!("replica-watch: {cause}"),
                "replica-watch: one bad check; the next one in a row alerts".to_owned(),
            ],
            String::new()
        )
    );
    assert_eq!(
        ended(&second),
        (
            Some(1),
            Vec::new(),
            format!("paseka-backup: replica-watch: {cause}\n")
        )
    );
    assert_eq!(
        ended(&third),
        (
            Some(0),
            vec![format!("replica-watch: the episode goes on: {cause}")],
            String::new()
        )
    );
    assert_eq!(
        ended(&good),
        (
            Some(0),
            vec![format!(
                "replica-watch: the episode ended: every replica within lag_alert 20m, {UNIT} \
                 active"
            )],
            String::new()
        )
    );
    assert_eq!(ended(&after), (Some(0), in_sync(0, 0), String::new()));
}

#[test]
fn a_good_check_between_two_bad_ones_starts_no_episode() {
    let root = Root::new();
    replicating(&root, "", 10);

    let mut codes = Vec::new();
    for active in ["failed", "active", "failed", "active"] {
        root.fake_systemctl(active, 0);
        codes.push(watch(&root).status.code());
    }

    assert_eq!(codes, [Some(0); 4]);
}

#[test]
fn nrestarts_that_grew_since_the_last_check_is_a_cause_and_a_lower_one_is_not() {
    let root = Root::new();
    replicating(&root, "", 10);
    let grew = |from: u64, to: u64| {
        format!(
            "{UNIT} restarted {} times since the last check, NRestarts {to}",
            to - from
        )
    };

    root.fake_systemctl("active", 3);
    let first = watch(&root);
    root.fake_systemctl("active", 4);
    let once = watch(&root);
    root.fake_systemctl("active", 6);
    let twice = watch(&root);
    root.fake_systemctl("active", 6);
    let steady = watch(&root);
    root.fake_systemctl("active", 0);
    let reset = watch(&root);

    assert_eq!(ended(&first), (Some(0), in_sync(0, 3), String::new()));
    assert_eq!(once.status.code(), Some(0));
    assert_eq!(stdout(&once)[0], format!("replica-watch: {}", grew(3, 4)));
    assert_eq!(
        ended(&twice),
        (
            Some(1),
            Vec::new(),
            format!("paseka-backup: replica-watch: {}\n", grew(4, 6))
        )
    );
    assert_eq!(steady.status.code(), Some(0));
    assert!(stdout(&steady)[0].starts_with("replica-watch: the episode ended: "));
    assert_eq!(ended(&reset), (Some(0), in_sync(0, 0), String::new()));
}

#[test]
fn a_replica_without_a_generation_is_a_cause() {
    let root = Root::new();
    let core = replicating(&root, "", 10);
    root.fake_systemctl("active", 0);

    let out = root.run_with(
        &["replica-watch"],
        &[(
            "FAKE_LITESTREAM_GENERATIONS",
            "name  generation  lag  start  end",
        )],
    );

    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out)[..2],
        [
            format!(
                "replica-watch: paseka/memory.archive {} has no generation in its replica",
                s(&core.archive)
            ),
            format!(
                "replica-watch: paseka/engine.journal {} has no generation in its replica",
                s(&core.journal)
            ),
        ]
    );
}

#[test]
fn a_watch_that_cannot_run_exits_1_with_one_line_and_keeps_its_episode_count() {
    let root = Root::new();
    replicating(&root, "", 10);
    root.fake_systemctl("inactive", 0);
    let first = watch(&root);
    let unread = root.run_with(
        &["replica-watch"],
        &[(
            "FAKE_LITESTREAM_GENERATIONS",
            "name  generation  lag  start  end\nfile  0a  1s  yesterday  today",
        )],
    );
    fs::remove_file(root.bin.join("litestream")).expect("rm litestream");
    let missing = watch(&root);
    root.fake_litestream(&root.bin, "v0.3.14");
    let second = watch(&root);

    assert_eq!(first.status.code(), Some(0));
    assert_eq!(
        ended(&unread),
        (
            Some(1),
            Vec::new(),
            "paseka-backup: replica-watch: litestream generations printed a line it cannot \
             read: \"file  0a  1s  yesterday  today\"\n"
                .to_owned()
        )
    );
    assert_eq!(
        ended(&missing),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: litestream: not found in {} or on PATH\n",
                s(&root.dirs.home.join(".local/bin"))
            )
        )
    );
    assert_eq!(second.status.code(), Some(1));
}

#[test]
fn with_replication_off_the_watch_and_the_check_say_so_and_exit_0() {
    let root = Root::new();
    core(&root);

    for step in ["replica-watch", "replica-check"] {
        assert_eq!(
            ended(&root.run(&[step])),
            (Some(0), vec![format!("{step}: {OFF}")], String::new())
        );
    }
    assert_eq!(root.litestream_calls(), Vec::<Vec<String>>::new());
}

/// The directory of the restored copies.
fn check_dir(root: &Root) -> PathBuf {
    root.dirs.cache.join("paseka-backup/replica-check")
}

#[test]
fn replica_check_restores_and_checks_each_replica_then_removes_the_copies() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    let stale = check_dir(&root).join("0.sqlite3");
    common::write(&stale, "a copy a killed check left");

    let out = root.run(&["replica-check"]);

    assert_eq!(
        ended(&out),
        (
            Some(0),
            [
                ("memory.archive", &core.archive),
                ("engine.journal", &core.journal),
            ]
            .iter()
            .map(|(name, db)| format!(
                "replica-check: paseka/{name} {}: the latest position restored, integrity check ok",
                s(db)
            ))
            .collect(),
            String::new()
        )
    );
    let restores: Vec<Vec<String>> = root
        .litestream_calls()
        .into_iter()
        .filter(|c| c[0] == "restore")
        .collect();
    assert_eq!(restores.len(), 2);
    for (n, call) in restores.iter().enumerate() {
        assert_eq!(
            call[3..5],
            [
                "-o".to_owned(),
                s(&check_dir(&root).join(format!("{n}.sqlite3")))
            ]
        );
        assert!(!call.contains(&"-timestamp".to_owned()));
    }
    assert!(!check_dir(&root).exists());
}

#[test]
fn a_replica_that_does_not_restore_fails_the_check_with_one_line() {
    let root = Root::new();
    let core = replicating(&root, "", 0);

    let out = root.run_with(&["replica-check"], &[("FAKE_LITESTREAM_FAIL_RESTORE", "1")]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "paseka-backup: replica-check: litestream exited 1 restoring paseka/memory.archive \
             {}\npaseka-backup: replica-check: litestream exited 1 restoring \
             paseka/engine.journal {}\n",
            s(&core.archive),
            s(&core.journal)
        )
    );
    assert!(!check_dir(&root).exists());
}

#[test]
fn a_restored_copy_that_fails_its_check_fails_the_check() {
    let root = Root::new();
    let core = replicating(&root, "", 0);
    fs::write(&core.journal, vec![0x5a; 8192]).expect("garbage");

    let out = root.run(&["replica-check"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out).len(), 1, "{:?}", stdout(&out));
    let err = stderr(&out);
    assert!(
        err.starts_with(&format!(
            "paseka-backup: replica-check: paseka/engine.journal {} integrity_check of the copy ",
            s(&core.journal)
        )) && err.lines().count() == 1,
        "{err}"
    );
}

#[test]
fn replica_check_waits_for_the_spool_lock_of_the_nightly_run() {
    let root = Root::new();
    replicating(&root, "", 0);
    let held = Spool::open(&root.spool()).expect("lock");

    let mut child = root
        .command(&["replica-check"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    let waiting = lines.next().expect("a line").expect("read");
    let restores_while_held = root
        .litestream_calls()
        .iter()
        .filter(|c| c[0] == "restore")
        .count();
    drop(held);
    let rest: Vec<String> = lines.map(|l| l.expect("read")).collect();
    let status = child.wait().expect("wait");

    assert_eq!(
        waiting,
        format!(
            "replica-check: the spool {} is locked by another run; waiting for it",
            s(&root.spool())
        )
    );
    assert_eq!(restores_while_held, 0);
    assert_eq!((status.code(), rest.len()), (Some(0), 2), "{rest:?}");
}
