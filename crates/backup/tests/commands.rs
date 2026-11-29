//! The `[[pre]]` commands and the command states of `paseka-backup backup` against the fake
//! restic of `tests/common` (ADR-0118 sections 4.3, 6 and 7.4).

mod common;

use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use common::{Root, s, stderr, stdout, write};
use paseka_backup::spool::Spool;
use rusqlite::Connection;

const MIB: u64 = 1 << 20;
/// Well above a killed or ended child's run, well below a timeout nobody enforced.
const PROMPT: Duration = Duration::from_secs(20);

fn spool(root: &Root) -> PathBuf {
    root.dirs.cache.join("paseka-backup/spool")
}

/// An existing repository and its key, so that a run is not the first use.
fn initialised(root: &Root) {
    let data = root.dirs.data();
    write(&data.join("repo/config"), "");
    write(&data.join("password"), "synthetic-key-value-7f3a");
}

/// `backup.toml` without the core's manifest and one manifest of `blocks`.
fn manifest(root: &Root, blocks: &[String]) {
    root.backup_toml("[backup]\ncore = false\n");
    root.manifest("m.toml", &blocks.join("\n"));
}

fn toml_array(argv: &[&str]) -> String {
    let items: Vec<String> = argv.iter().map(|a| format!("\"{a}\"")).collect();
    format!("[{}]", items.join(", "))
}

fn pre(argv: &[&str], extra: &str) -> String {
    format!("[[pre]]\nargv = {}\n{extra}", toml_array(argv))
}

fn sqlite_state(path: &Path) -> String {
    format!(
        "[[state]]\nmodule = \"example\"\npath = \"{}\"\nkind = \"sqlite\"\n",
        s(path)
    )
}

/// A command state `example/dump.bin` labelled `/srv/example/dump`.
fn command_state(argv: &[&str], extra: &str) -> String {
    format!(
        "[[state]]\nmodule = \"example\"\npath = \"/srv/example/dump\"\nkind = \"command\"\n\
         name = \"dump.bin\"\nargv = {}\n{extra}",
        toml_array(argv)
    )
}

fn make_db(path: &Path) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    Connection::open(path)
        .expect("open")
        .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
        .expect("schema");
}

/// The paths the last `restic backup` call got in its list.
fn files_from(root: &Root) -> Vec<String> {
    let n = root.restic_calls().len();
    root.recorded("files-from", n)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The names in the spool directory of module `example`.
fn module_files(root: &Root) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(spool(root).join("example"))
        .expect("module dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A run of `backup` and how long it took.
fn timed(root: &Root) -> (Output, Duration) {
    let started = Instant::now();
    let out = root.run(&["backup"]);
    (out, started.elapsed())
}

#[test]
fn a_failed_pre_warns_or_fails_by_fatal_and_the_copies_and_the_backup_still_run() {
    let root = Root::new();
    initialised(&root);
    let db = root.srv.join("app.db");
    make_db(&db);
    let absent = root.srv.join("no-such-program");
    let script = "readlink /proc/self/fd/0; echo pre-err >&2; exit 3";
    let pres = |fatal: bool| {
        let extra = format!("fatal = {fatal}\n");
        vec![
            pre(&["sh", "-c", script], &extra),
            pre(&["sleep", "30"], &format!("timeout_s = 1\n{extra}")),
            pre(&[&s(&absent)], &extra),
            sqlite_state(&db),
        ]
    };
    let exited = format!("sh -c {script}: exited 3");
    let timed_out = "sleep 30: timed out after 1 s".to_owned();
    let not_run = format!(
        "{}: cannot be run: No such file or directory (os error 2)",
        s(&absent)
    );
    let copy = spool(&root).join("example/app.db");

    manifest(&root, &pres(false));
    let stdin = root.srv.join("stdin.txt");
    write(&stdin, "the run's own stdin\n");
    let started = Instant::now();
    let out = root
        .command(&["backup"])
        .stdin(File::open(&stdin).expect("stdin"))
        .output()
        .expect("run");
    assert!(started.elapsed() < PROMPT);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let lines = stdout(&out);
    let warnings: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("warning: "))
        .collect();
    let warned = [&exited, &timed_out, &not_run]
        .map(|p| format!("warning: pre {p}; the run goes on with the data as it is"));
    assert_eq!(warnings, warned.iter().collect::<Vec<_>>());
    let output: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("pre output: "))
        .collect();
    assert_eq!(output, ["pre output: /dev/null", "pre output: pre-err"]);
    assert!(copy.is_file());
    assert_eq!(root.restic_calls().len(), 2);
    assert!(files_from(&root).contains(&s(&copy)));

    manifest(&root, &pres(true));
    let (out, took) = timed(&root);
    assert!(took < PROMPT);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            [&exited, &timed_out, &not_run]
                .map(|p| format!("paseka-backup: pre: {p}\n"))
                .concat()
        )
    );
    assert!(!stdout(&out).iter().any(|l| l.starts_with("warning: ")));
    assert!(
        stdout(&out)
            .iter()
            .any(|l| l.starts_with(&format!("reused {} -> ", s(&db))))
    );
    assert_eq!(root.restic_calls().len(), 4);
    assert_eq!(root.restic_calls()[3][2], "backup");
    assert!(
        stdout(&out)
            .last()
            .is_some_and(|l| l.contains(" s, 3 failures, "))
    );
}

#[test]
fn a_command_output_within_max_mb_lands_in_the_spool_and_a_failed_one_keeps_the_previous() {
    let root = Root::new();
    initialised(&root);
    let source = root.srv.join("source.bin");
    let bytes: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    write(&source, &bytes);
    let dest = spool(&root).join("example/dump.bin");

    manifest(
        &root,
        &[command_state(
            &["head", "-c", "1000", &s(&source)],
            "max_mb = 1\n",
        )],
    );
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert_eq!(fs::read(&dest).expect("output"), bytes);
    assert_eq!(fs::metadata(&dest).expect("output").mode() & 0o777, 0o600);
    assert!(files_from(&root).contains(&s(&dest)));
    assert!(
        stdout(&out).iter().any(|l| l.starts_with(&format!(
            "command example/dump.bin -> {}: 1000 B (",
            s(&dest)
        ))),
        "{:?}",
        stdout(&out)
    );

    let cases: [(&[&str], &str, &str); 4] = [
        (&["yes", "synthetic"], "", "its output is longer than 1 MiB"),
        (
            &["sh", "-c", "echo partial; echo why >&2; exit 2"],
            "",
            "exited 2",
        ),
        (&["true"], "", "its output is empty"),
        (
            &["sh", "-c", "echo started; sleep 30"],
            "timeout_s = 1\n",
            "timed out after 1 s",
        ),
    ];
    for (argv, extra, reason) in cases {
        manifest(
            &root,
            &[command_state(argv, &format!("max_mb = 1\n{extra}"))],
        );
        let (out, took) = timed(&root);
        assert!(took < PROMPT, "{argv:?} took {took:?}");
        assert_eq!(
            (out.status.code(), stderr(&out)),
            (
                Some(1),
                format!(
                    "paseka-backup: command: example/dump.bin: {reason}; the previous output is kept\n"
                )
            ),
            "{argv:?}"
        );
        assert_eq!(fs::read(&dest).expect("output"), bytes, "{argv:?}");
        assert_eq!(module_files(&root), ["dump.bin"], "{argv:?}");
        assert!(files_from(&root).contains(&s(&dest)), "{argv:?}");
        if reason == "exited 2" {
            assert!(stdout(&out).contains(&"command example/dump.bin stderr: why".to_owned()));
        }
    }
}

#[test]
fn a_command_whose_requires_is_missing_is_skipped_and_keeps_its_previous_output() {
    let root = Root::new();
    initialised(&root);
    let requires = root.srv.join("docs");
    fs::create_dir_all(&requires).expect("mkdir");
    let dest = spool(&root).join("example/dump.bin");
    let requires_key = format!("max_mb = 1\nrequires = \"{}\"\n", s(&requires));

    manifest(
        &root,
        &[command_state(&["echo", "synthetic dump"], &requires_key)],
    );
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(fs::read(&dest).expect("output"), b"synthetic dump\n");

    fs::remove_dir(&requires).expect("rm");
    manifest(&root, &[command_state(&["false"], &requires_key)]);
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let skipped: Vec<String> = stdout(&out)
        .into_iter()
        .filter(|l| l.starts_with("skipped ") || l.starts_with("command "))
        .collect();
    assert_eq!(
        skipped,
        [format!(
            "skipped command example /srv/example/dump: {} does not exist",
            s(&requires)
        )]
    );
    assert_eq!(fs::read(&dest).expect("output"), b"synthetic dump\n");
    assert!(files_from(&root).contains(&s(&dest)));
}

#[test]
fn the_free_space_check_counts_max_mb_of_each_due_command_state() {
    let root = Root::new();
    initialised(&root);
    let db = root.srv.join("app.db");
    make_db(&db);
    let size = fs::metadata(&db).expect("db").len();
    let spool = spool(&root);
    let free = Spool::open(&spool)
        .expect("spool")
        .free_bytes()
        .expect("free");
    assert!(size < free, "the database alone fits");
    let max_mb = free / MIB + 1;
    let state = |extra: &str| {
        command_state(
            &["echo", "synthetic dump"],
            &format!("max_mb = {max_mb}\n{extra}"),
        )
    };

    manifest(&root, &[sqlite_state(&db), state("")]);
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    let prefix = format!("paseka-backup: spool: {} has ", s(&spool));
    let suffix = format!(
        " MiB free, the copies of this run need up to {} MiB\n",
        (size + max_mb * MIB).div_ceil(MIB)
    );
    let mib = err
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(&suffix))
        .unwrap_or_else(|| panic!("{err}"));
    assert!(mib.parse::<u64>().expect("MiB") <= free / MIB + 1);
    assert!(!spool.join("example").exists(), "no copy and no output");
    assert_eq!(root.restic_calls(), [vec!["version".to_owned()]]);

    let absent = root.srv.join("absent");
    manifest(
        &root,
        &[
            sqlite_state(&db),
            state(&format!("requires = \"{}\"\n", s(&absent))),
        ],
    );
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert_eq!(module_files(&root), ["app.db"]);
}
